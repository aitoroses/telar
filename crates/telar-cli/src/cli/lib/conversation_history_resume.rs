use super::conversation_auth::Binding;
use super::conversation_endpoint::Page;
use super::conversation_history_index::{
    ChunkLines, ChunkStep, EnvelopeSizing, HASH_CHUNK_BYTES, HistoryIndex, HistoryMetrics,
    MAX_BYTES, PAGE_BYTES, PageEnd, VerifyOutcome, VerifyPass, digest_hex, fold_snapshot_items,
    item_id_order, read_chunk_step, reduce_chunk,
};
use super::conversation_history_state::{
    IncompleteRecheck, IncompleteWitness, MAX_LOG, PrefixCheck, RebuildMode, ResumeState,
    ResumeStep, SeedPhase, StampCheck, Stream, StreamPhase,
};
use super::conversation_lifecycle::StreamOwner;
use super::runner_impl::InstallationWorld;
use core::mem;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use telar_powers::files::FileStamp;

pub(super) fn begin_resume(
    s: &mut Stream,
    (binding, owner, request): (&Binding, StreamOwner, &str),
    from: &Value,
    metrics: &mut HistoryMetrics,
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
    let envelope = EnvelopeSizing::new(binding, request, &s.epoch);
    metrics.page_encode_bytes = metrics
        .page_encode_bytes
        .saturating_add(envelope.base_len());
    if envelope.frame_len(s.sent, PageEnd::Complete, 0) > PAGE_BYTES {
        return false;
    }
    s.watch = Some(watch);
    s.phase = StreamPhase::Resuming(build_resume_state(s, owner, from_off, stamp, envelope));
    true
}

fn build_resume_state(
    s: &Stream,
    owner: StreamOwner,
    from_off: u64,
    stamp: FileStamp,
    envelope: EnvelopeSizing,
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
        staged_index: HistoryIndex::default(),
        staged_items: Vec::new(),
        staged_log: s.log.clone(),
        staged_sent: s.sent,
        delta_item_bytes: BTreeMap::new(),
        delta_total_bytes: 0,
        envelope,
        seed_queue: VecDeque::new(),
        seed_phase,
        validated_stamp: stamp,
        verify: None,
        spill: None,
        incomplete: None,
    })
}

pub(super) fn step_resume(
    s: &mut Stream,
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
        StampCheck::Failed => return ResumeStep::YieldFallback,
    }
    if r.prefix == PrefixCheck::Pending {
        let Some(more) = step_resume_prefix(s, &mut r, world, metrics) else {
            return ResumeStep::YieldFallback;
        };
        if more || r.seed_phase != SeedPhase::Done || r.high_water > r.target_prefix {
            s.phase = StreamPhase::Resuming(r);
            return ResumeStep::Pending;
        }
        return finish_resume(s, r, metrics, touched);
    }
    if r.seed_phase != SeedPhase::Done {
        return match step_seed_prior_delta(&mut r, metrics) {
            SeedStep::More => {
                s.phase = StreamPhase::Resuming(r);
                ResumeStep::Pending
            }
            SeedStep::Done if r.scan_offset < r.high_water => {
                s.phase = StreamPhase::Resuming(r);
                ResumeStep::Pending
            }
            SeedStep::Done => finish_resume(s, r, metrics, touched),
            SeedStep::Overflow | SeedStep::Failed => ResumeStep::YieldFallback,
        };
    }
    if r.scan_offset < r.high_water {
        return match step_resume_suffix(s, &mut r, world, metrics) {
            SuffixStep::More => {
                s.phase = StreamPhase::Resuming(r);
                ResumeStep::Pending
            }
            SuffixStep::Done => finish_resume(s, r, metrics, touched),
            SuffixStep::Overflow | SuffixStep::Failed => ResumeStep::YieldFallback,
        };
    }
    finish_resume(s, r, metrics, touched)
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
    r.spill = None;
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
        match read_chunk_step(
            &s.at,
            s.file_id,
            (r.scan_offset, r.target_prefix),
            (&mut r.spill, &r.verify_hasher),
            metrics,
        ) {
            ChunkStep::Spilled(_) => return Some(true),
            ChunkStep::Lines(cl) => {
                let slice = cl.bytes.get(..cl.cut)?;
                let route_meta = (
                    &s.route.profile,
                    s.route.session.as_str(),
                    s.route.cwd.as_str(),
                );
                let changes = reduce_chunk(
                    world,
                    route_meta,
                    (slice, cl.lines),
                    &mut r.staged_index,
                    metrics,
                )?;
                fold_snapshot_items(&mut r.staged_items, changes)?;
                r.verify_hasher = cl.new_hasher;
                r.scan_offset = cl.new_end;
            }
            ChunkStep::Incomplete { .. } | ChunkStep::Invalid => return None,
        }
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

fn rough_json_len(root: &Value) -> usize {
    let mut total = 0_usize;
    let mut stack = vec![root];
    while let Some(v) = stack.pop() {
        match v {
            Value::Null => total = total.saturating_add(4),
            Value::Bool(b) => total = total.saturating_add(if *b { 4 } else { 5 }),
            Value::Number(_) => total = total.saturating_add(20),
            Value::String(s) => total = total.saturating_add(s.len().saturating_add(2)),
            Value::Array(items) => {
                total = total.saturating_add(2).saturating_add(items.len());
                for item in items {
                    stack.push(item);
                }
            }
            Value::Object(map) => {
                total = total.saturating_add(2);
                for (k, val) in map {
                    total = total.saturating_add(k.len().saturating_add(4));
                    stack.push(val);
                }
            }
        }
    }
    total
}

fn record_delta_size(r: &mut ResumeState, order: usize, item_len: usize) -> bool {
    let prev = r.delta_item_bytes.insert(order, item_len).unwrap_or(0);
    r.delta_total_bytes = r
        .delta_total_bytes
        .saturating_sub(prev)
        .saturating_add(item_len);
    let sep = r.delta_item_bytes.len().saturating_sub(1);
    let total = r.envelope.frame_len(
        r.staged_sent,
        PageEnd::Complete,
        r.delta_total_bytes.saturating_add(sep),
    );
    total <= PAGE_BYTES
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
        .map(|(_, ord)| *ord)
        .collect();
    r.seed_queue = orders.into_iter().collect();
    r.seed_phase = SeedPhase::Draining;
    true
}

fn step_seed_prior_delta(r: &mut ResumeState, metrics: &mut HistoryMetrics) -> SeedStep {
    if r.seed_phase == SeedPhase::Pending && !prepare_seed_queue(r) {
        return SeedStep::Failed;
    }
    let mut turn_bytes = 0_usize;
    while let Some(&ord) = r.seed_queue.front() {
        let Some(item) = r.staged_items.get(ord) else {
            return SeedStep::Failed;
        };
        let est = rough_json_len(item);
        if turn_bytes > 0 && turn_bytes.saturating_add(est) > HASH_CHUNK_BYTES {
            return SeedStep::More;
        }
        let _ = r.seed_queue.pop_front();
        let item_len = item.to_string().len();
        metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(item_len);
        turn_bytes = turn_bytes.saturating_add(item_len);
        if !record_delta_size(r, ord, item_len) {
            return SeedStep::Overflow;
        }
        if turn_bytes >= HASH_CHUNK_BYTES && !r.seed_queue.is_empty() {
            return SeedStep::More;
        }
    }
    r.seed_phase = SeedPhase::Done;
    SeedStep::Done
}

fn ingest_suffix_changes(
    r: &mut ResumeState,
    changes: Vec<Value>,
    metrics: &mut HistoryMetrics,
) -> Option<bool> {
    let max_log_u64 = u64::try_from(MAX_LOG).unwrap_or(u64::MAX);
    for item in changes {
        let (id, order) = item_id_order(&item)?;
        fold_snapshot_items(&mut r.staged_items, vec![item.clone()])?;
        r.staged_sent = r.staged_sent.saturating_add(1);
        r.staged_log.push_back((id, order));
        if r.staged_log.len() > MAX_LOG {
            drop(r.staged_log.pop_front());
        }
        if r.staged_sent.saturating_sub(r.from_off) > max_log_u64 {
            return Some(false);
        }
        let item_len = item.to_string().len();
        metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(item_len);
        if !record_delta_size(r, order, item_len) {
            return Some(false);
        }
    }
    Some(true)
}

fn apply_resume_suffix_lines(
    s: &Stream,
    r: &mut ResumeState,
    world: &mut InstallationWorld,
    cl: ChunkLines,
    metrics: &mut HistoryMetrics,
) -> SuffixStep {
    if cl.stamp != r.validated_stamp {
        return handle_resume_stamp_change(s, r, cl.stamp);
    }
    let Some(slice) = cl.bytes.get(..cl.cut) else {
        return SuffixStep::Failed;
    };
    let route_meta = (
        &s.route.profile,
        s.route.session.as_str(),
        s.route.cwd.as_str(),
    );
    let Some(changes) = reduce_chunk(
        world,
        route_meta,
        (slice, cl.lines),
        &mut r.staged_index,
        metrics,
    ) else {
        return SuffixStep::Failed;
    };
    match ingest_suffix_changes(r, changes, metrics) {
        Some(true) => {}
        Some(false) => return SuffixStep::Overflow,
        None => return SuffixStep::Failed,
    }
    r.verify_hasher = cl.new_hasher;
    r.scan_offset = cl.new_end;
    r.incomplete = cl.trailing_incomplete.map(|end| IncompleteWitness {
        end,
        stamp: cl.stamp,
    });
    if cl.has_more_before_limit {
        SuffixStep::More
    } else {
        SuffixStep::Done
    }
}

fn handle_resume_stamp_change(s: &Stream, r: &mut ResumeState, stamp: FileStamp) -> SuffixStep {
    r.spill = None;
    if stamp.id() != s.file_id || stamp.size() < r.scan_offset || stamp.size() > MAX_BYTES {
        return SuffixStep::Failed;
    }
    if r.scan_offset > 0 {
        r.verify = Some(VerifyPass::new(stamp, r.scan_offset));
    } else {
        r.validated_stamp = stamp;
        r.high_water = r.high_water.min(stamp.size());
    }
    SuffixStep::More
}

fn step_resume_suffix(
    s: &Stream,
    r: &mut ResumeState,
    world: &mut InstallationWorld,
    metrics: &mut HistoryMetrics,
) -> SuffixStep {
    match read_chunk_step(
        &s.at,
        s.file_id,
        (r.scan_offset, r.high_water),
        (&mut r.spill, &r.verify_hasher),
        metrics,
    ) {
        ChunkStep::Spilled(stamp) => {
            if stamp == r.validated_stamp {
                SuffixStep::More
            } else {
                handle_resume_stamp_change(s, r, stamp)
            }
        }
        ChunkStep::Incomplete { end, stamp } => {
            if stamp == r.validated_stamp {
                r.incomplete = Some(IncompleteWitness { end, stamp });
                SuffixStep::Done
            } else {
                handle_resume_stamp_change(s, r, stamp)
            }
        }
        ChunkStep::Lines(cl) => apply_resume_suffix_lines(s, r, world, cl, metrics),
        ChunkStep::Invalid => SuffixStep::Failed,
    }
}

fn finish_resume(
    s: &mut Stream,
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
        StampCheck::Failed => return ResumeStep::YieldFallback,
    }
    let Some(page) = assemble_resume_page(s, &r) else {
        return ResumeStep::YieldFallback;
    };
    s.index = r.staged_index;
    s.index_ready = r.rebuild == RebuildMode::RebuildIndex;
    s.items = r.staged_items;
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

fn assemble_resume_page(s: &Stream, r: &ResumeState) -> Option<Page> {
    let base = r
        .staged_sent
        .saturating_sub(u64::try_from(r.staged_log.len()).unwrap_or(u64::MAX));
    if r.from_off < base {
        return None;
    }
    let cursor = s.cursor(r.staged_sent);
    let mut items = Vec::with_capacity(r.delta_item_bytes.len());
    let mut body = 0_usize;
    for (&ord, &len) in &r.delta_item_bytes {
        let sep = usize::from(!items.is_empty());
        let next_body = body.saturating_add(sep).saturating_add(len);
        if r.envelope
            .frame_len(r.staged_sent, PageEnd::Complete, next_body)
            > PAGE_BYTES
        {
            return None;
        }
        items.push(r.staged_items.get(ord)?.clone());
        body = next_body;
    }
    Some(Page {
        cursor,
        items,
        complete: true,
    })
}
