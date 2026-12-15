use super::attach_transcript::RangeRead;
use super::conversation_auth::Binding;
use super::conversation_budget::TurnBudget;
use super::conversation_history_batch::{
    DeferredSuffix, OpenRetire, ResumeWindow, all_retired_replaced, assemble_resume_page,
    compute_seed_orders, fold_compact_items_filtered, fold_item_ids, read_or_take_deferred,
    validate_fold_item_ids,
};
use super::conversation_history_compact::{
    CompactHistoryItem, CompactItemId, fold_one_compact_item, validate_fold_compact_items,
};
use super::conversation_history_index::{
    ChunkStep, HASH_CHUNK_BYTES, HistoryIndex, HistoryMetrics, LineSpill, MAX_BYTES, PAGE_BYTES,
    PageEnd, VerifyOutcome, VerifyPass, digest_hex, hash_update,
};
use super::conversation_history_reduce::{ChunkReducerPass, ReduceStep, ReducedChunk};
use super::conversation_history_stage::ReduceLimits;
use super::conversation_history_state::{
    IncompleteRecheck, IncompleteWitness, MAX_LOG, PrefixCheck, RebuildMode, ResumeStep, SeedPhase,
    StampCheck, Stream, StreamPhase,
};
use super::conversation_json_writer::{JsonWriter, WriteStep};
use super::conversation_lifecycle::StreamOwner;
#[cfg(test)]
use super::conversation_live_ledger::live_ledger;
use super::conversation_page_writer::{EnvelopeBuilder, EnvelopeStep, SnapshotEnvelope};
use super::runner_impl::InstallationWorld;
use core::mem;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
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
    pub(super) staged_index: HistoryIndex,
    pub(super) staged_items: Vec<Arc<CompactHistoryItem>>,
    pub(super) seed_orders: BTreeSet<usize>,
    pub(super) retired_orders: BTreeSet<usize>,
    pub(super) staged_log: VecDeque<(CompactItemId, usize)>,
    pub(super) staged_sent: u64,
    pub(super) delta_encoded: BTreeMap<usize, Vec<u8>>,
    pub(super) delta_total_bytes: usize,
    pub(super) env_builder: Option<EnvelopeBuilder>,
    pub(super) env: Option<SnapshotEnvelope>,
    pub(super) active_encode: Option<(usize, JsonWriter)>,
    pub(super) seed_queue: VecDeque<usize>,
    pub(super) suffix_encode_queue: VecDeque<usize>,
    pub(super) seed_phase: SeedPhase,
    pub(super) validated_stamp: FileStamp,
    pub(super) verify: Option<VerifyPass>,
    pub(super) spill: Option<LineSpill>,
    pub(super) deferred: Option<Box<DeferredSuffix>>,
    pub(super) pending_reduce: Option<ChunkReducerPass>,
    pub(super) incomplete: Option<IncompleteWitness>,
}

pub(super) struct RebuildState {
    pub(super) scan_offset: u64,
    pub(super) target_prefix: u64,
    pub(super) verify_hasher: Sha256,
    pub(super) staged_index: HistoryIndex,
    pub(super) staged_item_ids: Vec<CompactItemId>,
    pub(super) spill: Option<LineSpill>,
    pub(super) deferred: Option<Box<DeferredSuffix>>,
    pub(super) pending_reduce: Option<ChunkReducerPass>,
}

pub(super) fn begin_resume(
    s: &mut Stream,
    (binding, owner, request): (&Binding, StreamOwner, &str),
    from: &Value,
) -> bool {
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
        staged_index: HistoryIndex::default(),
        staged_items: Vec::new(),
        seed_orders: compute_seed_orders(&s.log, s.sent, from_off),
        retired_orders: BTreeSet::new(),
        staged_log: s.log.clone(),
        staged_sent: s.sent,
        delta_encoded: BTreeMap::new(),
        delta_total_bytes: 0,
        env_builder: Some(env_builder),
        env: None,
        active_encode: None,
        seed_queue: VecDeque::new(),
        suffix_encode_queue: VecDeque::new(),
        seed_phase,
        validated_stamp: stamp,
        verify: None,
        spill: None,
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
    match step_seed_prior_delta(&mut r, budget, metrics) {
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
    match step_encode_queue(&mut r, QueueKind::Suffix, budget, metrics) {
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

fn reconcile_resume_stamp(
    s: &Stream,
    r: &mut ResumeState,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> StampCheck {
    if let Some(mut pass) = r.verify.take() {
        let expected = digest_hex(&r.verify_hasher);
        return match pass.step(&s.at, s.file_id, &expected, (budget, metrics)) {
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
    if !r.retired_orders.is_empty() {
        return StampCheck::Failed;
    }
    r.spill = None;
    r.deferred = None;
    r.pending_reduce = None;
    if r.scan_offset == 0 {
        r.validated_stamp = cur;
        r.high_water = r.high_water.min(cur.size());
        return StampCheck::Clean;
    }
    let expected = digest_hex(&r.verify_hasher);
    let mut pass = VerifyPass::new(cur, r.scan_offset);
    match pass.step(&s.at, s.file_id, &expected, (budget, metrics)) {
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
    s: &Stream,
    r: &mut ResumeState,
    world: &mut InstallationWorld,
    mut pass: ChunkReducerPass,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Option<bool> {
    let route_meta = (
        &s.route.profile,
        s.route.session.as_str(),
        s.route.cwd.as_str(),
    );
    let open_retire = OpenRetire {
        window: None,
        items: &mut r.staged_items,
        retired: &mut r.retired_orders,
    };
    match pass.step_open(
        world,
        route_meta,
        (&r.staged_index, open_retire),
        (budget, metrics),
    ) {
        ReduceStep::Pending => {
            r.pending_reduce = Some(pass);
            Some(true)
        }
        ReduceStep::Done(red) => {
            if !all_retired_replaced(&r.retired_orders, &red.changes) {
                return None;
            }
            validate_fold_compact_items(&r.staged_items, &red.changes)?;
            let (cl, changes) = red.commit_index(&mut r.staged_index)?;
            fold_compact_items_filtered(
                &mut r.staged_items,
                changes,
                &r.seed_orders,
                &mut r.staged_index.interner,
            )?;
            r.retired_orders.clear();
            #[cfg(test)]
            live_ledger::finish_commit_items(&r.staged_items, &[]);
            r.verify_hasher = cl.new_hasher;
            r.scan_offset = cl.new_end;
            r.deferred = cl.deferred;
            Some(r.deferred.is_some())
        }
        ReduceStep::CapacityExceeded | ReduceStep::Failed => None,
    }
}

fn read_resume_prefix_rebuild(
    s: &Stream,
    r: &mut ResumeState,
    world: &mut InstallationWorld,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Option<bool> {
    if let Some(pass) = r.pending_reduce.take() {
        return step_resume_prefix_reduce(s, r, world, pass, (budget, metrics));
    }
    match read_or_take_deferred(
        &s.at,
        (s.file_id, r.validated_stamp),
        (r.scan_offset, r.target_prefix),
        (&mut r.deferred, &mut r.spill, &r.verify_hasher),
        (budget, metrics),
    ) {
        ChunkStep::BudgetExhausted | ChunkStep::Spilled => Some(true),
        ChunkStep::StampChanged(stamp) => match handle_resume_stamp_change(s, r, stamp) {
            SuffixStep::More => Some(true),
            SuffixStep::Done | SuffixStep::Overflow | SuffixStep::Failed => None,
        },
        ChunkStep::Lines(cl) => {
            let pass = ChunkReducerPass::new(
                *cl,
                &r.staged_index,
                (r.owner.0, s.seat.clone()),
                s.stages.clone(),
            );
            step_resume_prefix_reduce(s, r, world, pass, (budget, metrics))
        }
        ChunkStep::Incomplete { .. } | ChunkStep::Invalid => None,
    }
}

fn step_resume_prefix(
    s: &Stream,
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

fn record_delta_bytes(r: &mut ResumeState, order: usize, encoded: Vec<u8>) -> bool {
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
    let prev = r.delta_encoded.get(&order).map_or(0, Vec::len);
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
        .map(|(_, ord)| *ord)
        .collect();
    r.seed_queue = orders.into_iter().collect();
    r.seed_phase = SeedPhase::Draining;
    true
}

fn step_encode_queue(
    r: &mut ResumeState,
    kind: QueueKind,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> SeedStep {
    loop {
        if r.active_encode.is_none() {
            let next_ord = match kind {
                QueueKind::Seed => r.seed_queue.pop_front(),
                QueueKind::Suffix => r.suffix_encode_queue.pop_front(),
            };
            let Some(ord) = next_ord else {
                return SeedStep::Done;
            };
            let Some(compact) = r.staged_items.get(ord) else {
                return SeedStep::Failed;
            };
            let max_len = max_item_room(r, ord);
            r.active_encode = Some((ord, JsonWriter::new_value(compact.to_value(), max_len)));
        }
        let Some((ord, mut writer)) = r.active_encode.take() else {
            return SeedStep::Failed;
        };
        match writer.step(budget, metrics) {
            WriteStep::Pending => {
                r.active_encode = Some((ord, writer));
                return SeedStep::More;
            }
            WriteStep::Overflow | WriteStep::SoftLimit => return SeedStep::Overflow,
            WriteStep::Done(encoded) => {
                if !record_delta_bytes(r, ord, encoded) {
                    return SeedStep::Overflow;
                }
            }
        }
    }
}

fn step_seed_prior_delta(
    r: &mut ResumeState,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> SeedStep {
    if r.seed_phase == SeedPhase::Pending && !prepare_seed_queue(r) {
        return SeedStep::Failed;
    }
    let step = step_encode_queue(r, QueueKind::Seed, budget, metrics);
    if matches!(step, SeedStep::Done) {
        r.seed_phase = SeedPhase::Done;
    }
    step
}

fn ingest_suffix_changes(r: &mut ResumeState, changes: Vec<CompactHistoryItem>) -> Option<bool> {
    let max_log_u64 = u64::try_from(MAX_LOG).unwrap_or(u64::MAX);
    for item in changes {
        let shared = item.re_intern_id(&mut r.staged_index.interner);
        let id = shared.id.clone();
        let order = fold_one_compact_item(&mut r.staged_items, shared)?;
        r.staged_sent = r.staged_sent.saturating_add(1);
        r.staged_log.push_back((id, order));
        if r.staged_log.len() > MAX_LOG {
            drop(r.staged_log.pop_front());
        }
        if r.staged_sent.saturating_sub(r.from_off) > max_log_u64 {
            return Some(false);
        }
        r.suffix_encode_queue.push_back(order);
    }
    Some(true)
}

fn commit_resume_suffix_reduced(
    r: &mut ResumeState,
    red: ReducedChunk,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> SuffixStep {
    if !all_retired_replaced(&r.retired_orders, &red.changes)
        || validate_fold_compact_items(&r.staged_items, &red.changes).is_none()
    {
        #[cfg(test)]
        live_ledger::clear_owner(live_ledger::OwnerTag::PullChanges);
        return SuffixStep::Failed;
    }
    let max_log_u64 = u64::try_from(MAX_LOG).unwrap_or(u64::MAX);
    let add = u64::try_from(red.changes.len()).unwrap_or(u64::MAX);
    if r.staged_sent.saturating_add(add).saturating_sub(r.from_off) > max_log_u64 {
        #[cfg(test)]
        live_ledger::clear_owner(live_ledger::OwnerTag::PullChanges);
        return SuffixStep::Overflow;
    }
    let Some((cl, changes)) = red.commit_index(&mut r.staged_index) else {
        #[cfg(test)]
        live_ledger::clear_owner(live_ledger::OwnerTag::PullChanges);
        return SuffixStep::Failed;
    };
    let ingested = ingest_suffix_changes(r, changes);
    #[cfg(test)]
    live_ledger::finish_commit_items(&r.staged_items, &[]);
    match ingested {
        Some(true) => {}
        Some(false) => return SuffixStep::Overflow,
        None => return SuffixStep::Failed,
    }
    r.retired_orders.clear();
    r.verify_hasher = cl.new_hasher;
    r.scan_offset = cl.new_end;
    r.deferred = cl.deferred;
    r.incomplete = cl.trailing_incomplete.map(|end| IncompleteWitness {
        end,
        stamp: cl.stamp,
    });
    match step_encode_queue(r, QueueKind::Suffix, budget, metrics) {
        SeedStep::More => SuffixStep::More,
        SeedStep::Overflow => SuffixStep::Overflow,
        SeedStep::Failed => SuffixStep::Failed,
        SeedStep::Done => {
            if cl.has_more_before_limit || r.deferred.is_some() {
                SuffixStep::More
            } else {
                SuffixStep::Done
            }
        }
    }
}

fn step_resume_suffix_reduce(
    s: &Stream,
    r: &mut ResumeState,
    world: &mut InstallationWorld,
    mut pass: ChunkReducerPass,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> SuffixStep {
    let route_meta = (
        &s.route.profile,
        s.route.session.as_str(),
        s.route.cwd.as_str(),
    );
    let Some(frame) = r.env.as_ref() else {
        return SuffixStep::Failed;
    };
    let open_retire = OpenRetire {
        window: Some(ResumeWindow {
            previous: &r.delta_encoded,
            sent: r.staged_sent,
            frame,
        }),
        items: &mut r.staged_items,
        retired: &mut r.retired_orders,
    };
    match pass.step_open(
        world,
        route_meta,
        (&r.staged_index, open_retire),
        (budget, metrics),
    ) {
        ReduceStep::Pending => {
            r.pending_reduce = Some(pass);
            SuffixStep::More
        }
        ReduceStep::Done(red) => commit_resume_suffix_reduced(r, *red, (budget, metrics)),
        ReduceStep::CapacityExceeded => SuffixStep::Overflow,
        ReduceStep::Failed => SuffixStep::Failed,
    }
}

fn handle_resume_stamp_change(s: &Stream, r: &mut ResumeState, stamp: FileStamp) -> SuffixStep {
    if !r.retired_orders.is_empty() {
        return SuffixStep::Failed;
    }
    r.spill = None;
    r.deferred = None;
    r.pending_reduce = None;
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
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> SuffixStep {
    if let Some(pass) = r.pending_reduce.take() {
        return step_resume_suffix_reduce(s, r, world, pass, (budget, metrics));
    }
    match read_or_take_deferred(
        &s.at,
        (s.file_id, r.validated_stamp),
        (r.scan_offset, r.high_water),
        (&mut r.deferred, &mut r.spill, &r.verify_hasher),
        (budget, metrics),
    ) {
        ChunkStep::BudgetExhausted | ChunkStep::Spilled => SuffixStep::More,
        ChunkStep::StampChanged(stamp) => handle_resume_stamp_change(s, r, stamp),
        ChunkStep::Incomplete { end, stamp } => {
            r.incomplete = Some(IncompleteWitness { end, stamp });
            SuffixStep::Done
        }
        ChunkStep::Lines(cl) => {
            if cl.stamp != r.validated_stamp {
                return handle_resume_stamp_change(s, r, cl.stamp);
            }
            let used_log =
                usize::try_from(r.staged_sent.saturating_sub(r.from_off)).unwrap_or(MAX_LOG);
            let limits = ReduceLimits {
                item_max_changes: None,
                max_changes: MAX_LOG.saturating_sub(used_log),
                max_change_bytes: r.env.as_ref().map_or(0, |env| {
                    env.max_body_len(u64::MAX, PageEnd::Complete)
                        .saturating_sub(r.delta_total_bytes)
                        .saturating_sub(r.delta_encoded.len())
                }),
            };
            let pass = ChunkReducerPass::new(
                *cl,
                &r.staged_index,
                (r.owner.0, s.seat.clone()),
                s.stages.clone(),
            )
            .with_limits(limits);
            step_resume_suffix_reduce(s, r, world, pass, (budget, metrics))
        }
        ChunkStep::Invalid => SuffixStep::Failed,
    }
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
    let need_finish = r
        .delta_encoded
        .len()
        .saturating_sub(1)
        .saturating_add(SnapshotEnvelope::var_len(r.staged_sent, PageEnd::Complete));
    if budget.encode_rem() < need_finish {
        s.phase = StreamPhase::Resuming(r);
        return ResumeStep::Pending;
    }
    budget.charge_encode(need_finish);
    metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(need_finish);
    if !r.retired_orders.is_empty() {
        return ResumeStep::YieldFallback;
    }
    let Some(page) = assemble_resume_page(s, &r) else {
        return ResumeStep::YieldFallback;
    };
    s.index = r.staged_index;
    s.index_ready = r.rebuild == RebuildMode::RebuildIndex;
    s.item_ids = r.staged_items.iter().map(|i| i.id.clone()).collect();
    s.release_snapshot_bodies();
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

pub(super) fn start_rebuild_for_tail(s: &mut Stream) {
    if s.committed_end == 0 {
        s.index_ready = true;
        return;
    }
    s.phase = StreamPhase::Rebuilding(Box::new(RebuildState {
        scan_offset: 0,
        target_prefix: s.committed_end,
        verify_hasher: Sha256::new(),
        staged_index: HistoryIndex::default(),
        staged_item_ids: Vec::new(),
        spill: None,
        deferred: None,
        pending_reduce: None,
    }));
}

fn step_rebuild_reduce(
    s: &Stream,
    rb: &mut RebuildState,
    world: &mut InstallationWorld,
    mut pass: ChunkReducerPass,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Option<()> {
    let route_meta = (
        &s.route.profile,
        s.route.session.as_str(),
        s.route.cwd.as_str(),
    );
    match pass.step(world, route_meta, &rb.staged_index, (budget, metrics)) {
        ReduceStep::Pending => {
            rb.pending_reduce = Some(pass);
            Some(())
        }
        ReduceStep::Done(red) => {
            validate_fold_item_ids(&rb.staged_item_ids, &red.changes)?;
            let (cl, changes) = red.commit_index(&mut rb.staged_index)?;
            fold_item_ids(
                &mut rb.staged_item_ids,
                changes,
                &mut rb.staged_index.interner,
            )?;
            #[cfg(test)]
            live_ledger::finish_commit_items(&[], &rb.staged_item_ids);
            rb.verify_hasher = cl.new_hasher;
            rb.scan_offset = cl.new_end;
            rb.deferred = cl.deferred;
            Some(())
        }
        ReduceStep::CapacityExceeded | ReduceStep::Failed => None,
    }
}

fn apply_rebuild_chunk(
    s: &mut Stream,
    rb: &mut RebuildState,
    world: &mut InstallationWorld,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> Option<()> {
    if let Some(pass) = rb.pending_reduce.take() {
        return step_rebuild_reduce(s, rb, world, pass, (budget, metrics));
    }
    match read_or_take_deferred(
        &s.at,
        (s.file_id, s.validated_stamp),
        (rb.scan_offset, rb.target_prefix),
        (&mut rb.deferred, &mut rb.spill, &rb.verify_hasher),
        (budget, metrics),
    ) {
        ChunkStep::BudgetExhausted | ChunkStep::Spilled => Some(()),
        ChunkStep::StampChanged(stamp) => {
            rb.spill = None;
            rb.deferred = None;
            rb.pending_reduce = None;
            if stamp.id() != s.file_id || stamp.size() < s.committed_end || stamp.size() > MAX_BYTES
            {
                return None;
            }
            let _ = s.take_dirty();
            s.prefix_verify = Some(VerifyPass::new(stamp, s.committed_end));
            Some(())
        }
        ChunkStep::Lines(cl) => {
            let owner_id = s.owner.map_or(0, |id| id.0);
            let pass = ChunkReducerPass::new(
                *cl,
                &rb.staged_index,
                (owner_id, s.seat.clone()),
                s.stages.clone(),
            );
            step_rebuild_reduce(s, rb, world, pass, (budget, metrics))
        }
        ChunkStep::Incomplete { .. } | ChunkStep::Invalid => None,
    }
}

pub(super) fn step_rebuild_for_tail(
    s: &mut Stream,
    world: &mut InstallationWorld,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> Option<()> {
    let StreamPhase::Rebuilding(mut rb) = mem::replace(&mut s.phase, StreamPhase::Live) else {
        return Some(());
    };
    let cur = s.at.stamp()?;
    if cur.id() != s.file_id || cur.size() < s.committed_end || cur.size() > MAX_BYTES {
        return None;
    }
    if cur != s.validated_stamp && s.committed_end > 0 {
        rb.spill = None;
        rb.deferred = None;
        rb.pending_reduce = None;
        s.phase = StreamPhase::Rebuilding(rb);
        match s.verify_prefix_cut(cur, budget, metrics) {
            VerifyOutcome::Pending | VerifyOutcome::Verified(_) => return Some(()),
            VerifyOutcome::Failed => return None,
        }
    }
    apply_rebuild_chunk(s, &mut rb, world, budget, metrics)?;
    if rb.deferred.is_some() || rb.scan_offset < rb.target_prefix {
        s.phase = StreamPhase::Rebuilding(rb);
        return Some(());
    }
    if digest_hex(&rb.verify_hasher) != s.prefix_digest {
        return None;
    }
    s.index = rb.staged_index;
    s.item_ids = rb.staged_item_ids;
    s.release_snapshot_bodies();
    s.index_ready = true;
    s.phase = StreamPhase::Live;
    Some(())
}
