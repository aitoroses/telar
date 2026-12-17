#[path = "conversation_history_open.rs"]
mod opening;
use super::attach_transcript::Transcript;
use super::conversation_auth::Binding;
use super::conversation_budget::TurnBudget;
#[cfg(test)]
use super::conversation_budget::observe;
use super::conversation_endpoint::{Page, Paged, Upserts, WitnessStatus};
use super::conversation_history::Route;
use super::conversation_history_batch::{OpenState, adopt_verified_stamp_for_stream};
use super::conversation_history_index::{
    HistoryIndex, HistoryMetrics, MAX_BYTES, VerifyOutcome, VerifyPass, WatchMode, WatchSource,
    digest_hex,
};
pub(super) use super::conversation_history_index::{
    IncompleteRecheck, IncompleteWitness, PageCursor, PrefixCheck, RebuildMode, SeedPhase,
    StampCheck,
};
use super::conversation_history_resume::{
    RebuildState, ResumeState, start_rebuild_for_tail, step_rebuild_for_tail,
};
use super::conversation_history_stage::{ReduceLimits, StageTracker};
use super::conversation_inbound_frame::RequestId;
use super::conversation_lifecycle::StreamOwner;
#[cfg(test)]
use super::conversation_live_ledger::live_ledger;
use super::conversation_page_writer::{PageBuildStep, PageBuilder};
use super::conversation_range_delta::{PendingRevision, ReducedRangeChunk};
use super::conversation_range_reduce::{RangeReduceStep, RangeReducerPass};
use super::conversation_source_view::{SourceCache, SourceErr, SourceView};
use super::conversation_stream_reader::{DeferredRangeSuffix, StreamFileCursor};
use super::conversation_upsert_encoder::{RangeUpsertItem, UpsertItem};
use super::runner_impl::InstallationWorld;
#[cfg(test)]
use core::hint::black_box;
use core::mem;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::sync::Arc;
use telar_powers::files::{FileIdentity, FileStamp};

pub(super) const MAX_LOG: usize = 256;
pub(super) const POLL: u32 = 50;
pub(super) const UPSERT_TURN_ITEMS: usize = 16;
const MAX_PENDING_REVISIONS: usize = 1_024;
const STREAM_SOURCE_CACHE_PAGES: usize = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TailCheckMode {
    OnStampChange,
    ForceHash,
}

pub(super) enum StreamPhase {
    Opening(Box<OpenState>),
    Resuming(Box<ResumeState>),
    Rebuilding(Box<RebuildState>),
    Live,
    Detached,
}

pub(super) enum OpenStep {
    Ready(Page),
    Pending,
    Failed,
}

pub(super) enum ResumeStep {
    Ready(Page),
    Pending,
    Fallback,
    YieldFallback,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PeriodicMode {
    Enabled,
    Disabled,
}

pub(super) struct Stream {
    pub(super) owner: Option<StreamOwner>,
    pub(super) seat: String,
    pub(super) route: Route,
    pub(super) version: u64,
    pub(super) epoch: String,
    pub(super) at: Arc<Transcript>,
    pub(super) watch: Option<WatchSource>,
    pub(super) watch_mode: WatchMode,
    pub(super) file_id: FileIdentity,
    pub(super) validated_stamp: FileStamp,
    pub(super) committed_end: u64,
    pub(super) incomplete: Option<IncompleteWitness>,
    pub(super) recheck_incomplete: IncompleteRecheck,
    pub(super) prefix_hasher: Sha256,
    pub(super) prefix_digest: String,
    pub(super) index: HistoryIndex,
    pub(super) index_ready: bool,
    pub(super) source_cache: SourceCache,
    pub(super) pending: VecDeque<PendingRevision>,
    pub(super) sent: u64,
    pub(super) log: VecDeque<u32>,
    pub(super) page_cursor: Option<PageCursor>,
    pub(super) page_builder: Option<PageBuilder>,
    pub(super) prefix_verify: Option<VerifyPass>,
    pub(super) tail_deferred: Option<Box<DeferredRangeSuffix>>,
    pub(super) tail_reduce: Option<RangeReducerPass>,
    pub(super) stages: StageTracker,
    pub(super) idle: u32,
    #[cfg(test)]
    periodic_mode: PeriodicMode,
    #[cfg(test)]
    pub(super) batch_commits: usize,
    #[cfg(test)]
    pub(super) dup_text_copy: Vec<String>,
    pub(super) touched: u64,
    pub(super) phase: StreamPhase,
}

impl Stream {
    fn open_watch_for_mode(
        at: &Transcript,
        watch_mode: WatchMode,
        prior: Option<&WatchSource>,
    ) -> Option<WatchSource> {
        match watch_mode {
            WatchMode::Real => WatchSource::open(at, prior),
            #[cfg(test)]
            WatchMode::Manual => Some(WatchSource::manual()),
        }
    }

    pub(super) fn open_watch(&self) -> Option<WatchSource> {
        Self::open_watch_for_mode(&self.at, self.watch_mode, None)
    }

    pub(super) fn begin_open(
        (owner, seat): (StreamOwner, String),
        route: Route,
        (version, touched): (u64, u64),
        (epoch, request): (String, RequestId),
        (stages, watch_mode, prior): (StageTracker, WatchMode, Option<&Self>),
    ) -> Option<Self> {
        let at = Arc::new(Transcript::locate(&route.root, &route.path)?);
        let watch =
            Self::open_watch_for_mode(&at, watch_mode, prior.and_then(|s| s.watch.as_ref()))?;
        let stamp = at.stamp()?;
        if stamp.size() > MAX_BYTES {
            return None;
        }
        let hasher = Sha256::new();
        let empty_digest = digest_hex(&hasher);
        let open = Box::new(OpenState::new(stamp.size(), request));
        Some(Self {
            owner: Some(owner),
            seat,
            route,
            version,
            epoch,
            at,
            watch: Some(watch),
            watch_mode,
            file_id: stamp.id(),
            validated_stamp: stamp,
            committed_end: 0,
            incomplete: None,
            recheck_incomplete: IncompleteRecheck::Idle,
            prefix_hasher: hasher,
            prefix_digest: empty_digest,
            index: HistoryIndex::default(),
            index_ready: false,
            source_cache: SourceCache::new(STREAM_SOURCE_CACHE_PAGES),
            pending: VecDeque::new(),
            sent: 0,
            log: VecDeque::new(),
            page_cursor: None,
            page_builder: None,
            prefix_verify: None,
            tail_deferred: None,
            tail_reduce: None,
            stages,
            idle: 0,
            #[cfg(test)]
            periodic_mode: PeriodicMode::Enabled,
            #[cfg(test)]
            batch_commits: 0,
            #[cfg(test)]
            dup_text_copy: Vec::new(),
            touched,
            phase: StreamPhase::Opening(open),
        })
    }

    pub(super) fn known_end(&self) -> u64 {
        self.incomplete
            .map_or(self.committed_end, |w| w.end.max(self.committed_end))
    }

    pub(super) fn cursor(&self, offset: u64) -> Value {
        json!({ "epoch": self.epoch, "offset": offset })
    }

    pub(super) fn base(&self) -> u64 {
        self.sent
            .saturating_sub(u64::try_from(self.log.len()).unwrap_or(u64::MAX))
    }

    pub(super) fn offset_of(&self, from: &Value) -> Option<u64> {
        (self.base()..=self.sent).find(|o| *from == self.cursor(*o))
    }

    pub(super) const fn is_resuming_owner(&self, owner: StreamOwner) -> bool {
        matches!(&self.phase, StreamPhase::Resuming(r) if r.owner.0 == owner.0)
    }

    pub(super) const fn is_detached(&self) -> bool {
        self.owner.is_none() && matches!(self.phase, StreamPhase::Detached)
    }

    pub(super) fn watch_is_dirty(&self) -> bool {
        self.watch.as_ref().is_some_and(WatchSource::is_dirty)
    }

    #[cfg(test)]
    pub(super) fn freeze_stamp_to_current(&mut self) {
        if let Some(cur) = self.at.stamp() {
            self.validated_stamp = cur;
            if let Some(w) = self.incomplete.as_mut() {
                w.stamp = cur;
            }
        }
    }

    #[cfg(test)]
    pub(super) const fn disable_periodic_poll(&mut self) {
        self.periodic_mode = PeriodicMode::Disabled;
    }

    pub(super) fn periodic_poll_due(&self) -> bool {
        #[cfg(test)]
        if matches!(self.periodic_mode, PeriodicMode::Disabled) {
            return false;
        }
        self.idle.saturating_add(1) >= POLL && self.pending.is_empty()
    }

    pub(super) fn has_pending_work(&self) -> bool {
        matches!(
            self.phase,
            StreamPhase::Opening(_) | StreamPhase::Resuming(_) | StreamPhase::Rebuilding(_)
        ) || !self.pending.is_empty()
            || self.prefix_verify.is_some()
            || self.tail_deferred.is_some()
            || self.tail_reduce.is_some()
            || self.recheck_incomplete == IncompleteRecheck::Pending
            || self.watch_is_dirty()
            || self.periodic_poll_due()
            || self
                .at
                .stamp()
                .is_none_or(|st| st != self.validated_stamp || st.size() > self.known_end())
    }

    pub(super) fn pop_page(
        &mut self,
        (owner, binding): (StreamOwner, &Binding),
        from: &Value,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Paged {
        let Some(pc) = self.page_cursor.as_ref() else {
            return Paged::Unavailable;
        };
        let ok = self.owner == Some(owner)
            && matches!(self.phase, StreamPhase::Live)
            && self.route.generation == binding.generation
            && self.watch.is_some()
            && pc.expected_cursor == *from;
        if !ok {
            return Paged::Unavailable;
        }
        if self.prefix_verify.is_some() {
            let Some(cur) = self.at.stamp() else {
                return Paged::Unavailable;
            };
            if cur.id() != self.file_id || cur.size() < self.committed_end || cur.size() > MAX_BYTES
            {
                return Paged::Unavailable;
            }
            match self.verify_prefix_cut(cur, budget, metrics) {
                VerifyOutcome::Pending => return Paged::Pending,
                VerifyOutcome::Verified(_) => {}
                VerifyOutcome::Failed => return Paged::Unavailable,
            }
        }
        let Some(mut builder) = self.page_builder.take() else {
            return Paged::Unavailable;
        };
        let mut view = SourceView::file(
            &self.at,
            self.validated_stamp,
            &mut self.source_cache,
            budget,
            metrics,
        );
        let step = builder.step_from_index(&self.index, &mut view);
        self.page_builder = Some(builder);
        self.apply_next_page_step(step, budget, metrics)
    }

    fn apply_next_page_step(
        &mut self,
        step: PageBuildStep,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Paged {
        match step {
            PageBuildStep::Pending => Paged::Pending,
            PageBuildStep::StampChanged(cur) => {
                if cur.id() != self.file_id
                    || cur.size() < self.committed_end
                    || cur.size() > MAX_BYTES
                {
                    self.page_cursor = None;
                    self.page_builder = None;
                    self.source_cache.clear();
                    return Paged::Unavailable;
                }
                match self.verify_prefix_cut(cur, budget, metrics) {
                    VerifyOutcome::Pending | VerifyOutcome::Verified(_) => Paged::Pending,
                    VerifyOutcome::Failed => {
                        self.page_cursor = None;
                        self.page_builder = None;
                        self.source_cache.clear();
                        Paged::Unavailable
                    }
                }
            }
            PageBuildStep::Impossible => {
                self.page_cursor = None;
                self.page_builder = None;
                self.source_cache.clear();
                Paged::Unavailable
            }
            PageBuildStep::Ready { page, next_index } => {
                self.source_cache.clear();
                if page.complete {
                    self.page_cursor = None;
                    self.page_builder = None;
                } else {
                    self.advance_next_page_cursor(next_index, &page.cursor);
                }
                Paged::Ready(page)
            }
        }
    }

    fn advance_next_page_cursor(&mut self, next_index: usize, cursor: &Value) {
        if let Some(b) = self.page_builder.as_mut() {
            b.continue_next(next_index);
        }
        self.page_cursor = Some(PageCursor {
            expected_cursor: cursor.clone(),
        });
    }

    pub(super) fn pop_pending(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Option<Upserts> {
        if !self.index_ready || self.index.dirty {
            return Some(Vec::new());
        }
        let mut out = Vec::new();
        while out.len() < UPSERT_TURN_ITEMS {
            let Some(&rev) = self.pending.front() else {
                break;
            };
            let Ok(ord) = usize::try_from(rev.order) else {
                return None;
            };
            let mut view = SourceView::file(
                &self.at,
                self.validated_stamp,
                &mut self.source_cache,
                budget,
                metrics,
            );
            let (mut meta, _, _) = match self.index.item_descriptor(&mut view, ord) {
                Ok(Some(d)) => d,
                Ok(None) | Err(SourceErr::Invalid) => return None,
                Err(SourceErr::Budget) => break,
                Err(SourceErr::StampChanged(cur)) => {
                    self.recheck_pending(cur)?;
                    break;
                }
            };
            let _ = self.pending.pop_front();
            meta.revision = u64::from(rev.revision);
            let item = UpsertItem::from_range(RangeUpsertItem {
                meta,
                raw_start: rev.raw_start,
                raw_len: rev.raw_len(),
                at: Arc::clone(&self.at),
                stamp: self.validated_stamp,
            });
            out.push((self.cursor(rev.offset), item));
        }
        if !out.is_empty() {
            self.source_cache.clear();
        }
        #[cfg(test)]
        live_ledger::set_stream_pending_revisions(&self.pending);
        Some(out)
    }

    pub(super) fn detach(&mut self, touched: u64) {
        self.owner = None;
        self.watch = None;
        self.touched = touched;
        self.page_cursor = None;
        self.page_builder = None;
        self.prefix_verify = None;
        self.tail_deferred = None;
        self.tail_reduce = None;
        self.pending.clear();
        self.pending.shrink_to_fit();
        self.source_cache.clear();
        self.index.clear_metadata();
        self.index_ready = false;
        #[cfg(test)]
        self.dup_text_copy.clear();
        self.incomplete = None;
        self.recheck_incomplete = IncompleteRecheck::Idle;
        self.phase = StreamPhase::Detached;
        #[cfg(test)]
        live_ledger::clear_stream_owners();
    }

    pub(super) fn adopt_verified_stamp(&mut self, verified: FileStamp) {
        adopt_verified_stamp_for_stream(self, verified);
    }

    pub(super) fn invalidate_dirty_index(&mut self) {
        if self.index.dirty {
            self.index.clear_metadata();
            self.index_ready = self.committed_end == 0;
        }
    }

    pub(super) fn verify_prefix_cut(
        &mut self,
        cur: FileStamp,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> VerifyOutcome {
        if self.committed_end == 0 {
            self.adopt_verified_stamp(cur);
            return VerifyOutcome::Verified(cur);
        }
        let mut pass = match self.prefix_verify.take() {
            Some(existing) if existing.matches(cur, self.committed_end) => existing,
            Some(mut existing) => {
                if !existing.reset_for_stamp(cur, self.committed_end) {
                    return VerifyOutcome::Failed;
                }
                let _ = self.take_dirty();
                existing
            }
            None => {
                let _ = self.take_dirty();
                VerifyPass::new(cur, self.committed_end)
            }
        };
        match pass.step(
            &self.at,
            self.file_id,
            &self.prefix_digest,
            (budget, metrics),
        ) {
            VerifyOutcome::Pending => {
                self.prefix_verify = Some(pass);
                VerifyOutcome::Pending
            }
            VerifyOutcome::Verified(verified) => {
                self.adopt_verified_stamp(verified);
                VerifyOutcome::Verified(verified)
            }
            VerifyOutcome::Failed => VerifyOutcome::Failed,
        }
    }

    pub(super) fn step_send_witness(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> WitnessStatus {
        if !matches!(self.phase, StreamPhase::Live | StreamPhase::Rebuilding(_)) {
            return WitnessStatus::Invalid;
        }
        let woke = if self.prefix_verify.is_none() {
            self.take_dirty()
        } else {
            false
        };
        let Some(cur) = self.at.stamp() else {
            return WitnessStatus::Invalid;
        };
        if cur.id() != self.file_id || cur.size() < self.committed_end || cur.size() > MAX_BYTES {
            return WitnessStatus::Invalid;
        }
        if cur == self.validated_stamp && !woke && self.prefix_verify.is_none() {
            return WitnessStatus::Valid;
        }
        match self.verify_prefix_cut(cur, budget, metrics) {
            VerifyOutcome::Pending => WitnessStatus::Pending,
            VerifyOutcome::Verified(_) => WitnessStatus::Valid,
            VerifyOutcome::Failed => WitnessStatus::Invalid,
        }
    }

    pub(super) fn step_open(
        &mut self,
        binding: &Binding,
        world: &mut InstallationWorld,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> OpenStep {
        let StreamPhase::Opening(mut o) = mem::replace(&mut self.phase, StreamPhase::Detached)
        else {
            return OpenStep::Failed;
        };
        match opening::reconcile_open_stamp(self, &mut o, budget, metrics) {
            StampCheck::Clean => {}
            StampCheck::Pending => {
                self.phase = StreamPhase::Opening(o);
                return OpenStep::Pending;
            }
            StampCheck::Failed => return OpenStep::Failed,
        }
        if o.pending_reduce.is_some() || o.deferred.is_some() || o.read_offset < o.high_water {
            match opening::advance_open_chunk(self, world, &mut o, budget, metrics) {
                Some(true) => {
                    self.phase = StreamPhase::Opening(o);
                    return OpenStep::Pending;
                }
                Some(false) => {}
                None => return OpenStep::Failed,
            }
        }
        self.finish_open(binding, o, budget, metrics)
    }

    fn recheck_pending(&mut self, cur: FileStamp) -> Option<()> {
        if cur.id() != self.file_id || cur.size() < self.committed_end || cur.size() > MAX_BYTES {
            return None;
        }
        self.prefix_verify = Some(VerifyPass::new(cur, self.committed_end));
        Some(())
    }
    fn publish_first_page(
        &mut self,
        mut o: Box<OpenState>,
        first: Page,
        next_index: usize,
    ) -> OpenStep {
        let Ok(sent) = u64::try_from(self.index.item_count()) else {
            return OpenStep::Failed;
        };
        self.sent = sent;
        self.index_ready = true;
        self.source_cache.clear();
        if first.complete {
            self.page_cursor = None;
            self.page_builder = None;
        } else {
            self.install_open_page_builder(o.page_builder.take(), next_index, &first.cursor);
        }
        self.phase = StreamPhase::Live;
        OpenStep::Ready(first)
    }
    fn finish_open(
        &mut self,
        binding: &Binding,
        mut o: Box<OpenState>,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> OpenStep {
        match opening::reconcile_open_stamp(self, &mut o, budget, metrics) {
            StampCheck::Clean => {}
            StampCheck::Pending => {
                self.phase = StreamPhase::Opening(o);
                return OpenStep::Pending;
            }
            StampCheck::Failed => return OpenStep::Failed,
        }
        let builder = o
            .page_builder
            .get_or_insert_with(|| PageBuilder::new(binding, &o.request, &self.epoch, 0, 0));
        let mut view = SourceView::file(
            &self.at,
            self.validated_stamp,
            &mut self.source_cache,
            budget,
            metrics,
        );
        match builder.step_from_index(&self.index, &mut view) {
            PageBuildStep::Pending => {
                self.phase = StreamPhase::Opening(o);
                OpenStep::Pending
            }
            PageBuildStep::StampChanged(stamp) => {
                if o.handle_stamp_change(self.file_id, &mut self.validated_stamp, stamp)
                    .is_some()
                {
                    self.phase = StreamPhase::Opening(o);
                    OpenStep::Pending
                } else {
                    OpenStep::Failed
                }
            }
            PageBuildStep::Impossible => OpenStep::Failed,
            PageBuildStep::Ready {
                page: first,
                next_index,
            } => self.publish_first_page(o, first, next_index),
        }
    }

    fn install_open_page_builder(
        &mut self,
        builder: Option<PageBuilder>,
        next_index: usize,
        cursor: &Value,
    ) {
        if let Some(mut b) = builder {
            b.continue_next(next_index);
            self.page_builder = Some(b);
        }
        self.page_cursor = Some(PageCursor {
            expected_cursor: cursor.clone(),
        });
    }

    pub(super) fn begin_resume(
        &mut self,
        target: (&Binding, StreamOwner, &RequestId),
        from: &Value,
    ) -> bool {
        super::conversation_history_resume::begin_resume(self, target, from)
    }

    pub(super) fn step_resume(
        &mut self,
        world: &mut InstallationWorld,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
        touched: u64,
    ) -> ResumeStep {
        super::conversation_history_resume::step_resume(self, world, budget, metrics, touched)
    }

    fn consume_verified_uncommitted(
        &mut self,
        world: &mut InstallationWorld,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Option<Upserts> {
        let woke = self.take_dirty();
        let cur = self.at.stamp()?;
        if cur.id() != self.file_id || cur.size() < self.committed_end || cur.size() > MAX_BYTES {
            return None;
        }
        self.idle = 0;
        if cur != self.validated_stamp || (woke && self.committed_end > 0) {
            match self.verify_prefix_cut(cur, budget, metrics) {
                VerifyOutcome::Pending => return self.pop_pending(budget, metrics),
                VerifyOutcome::Verified(_) => {}
                VerifyOutcome::Failed => return None,
            }
        }
        if self.validated_stamp.size() <= self.committed_end {
            self.incomplete = None;
            self.recheck_incomplete = IncompleteRecheck::Idle;
            return self.pop_pending(budget, metrics);
        }
        if !budget.can_read_and_hash() {
            return self.pop_pending(budget, metrics);
        }
        if !self.index_ready && self.committed_end > 0 {
            self.recheck_incomplete = IncompleteRecheck::Idle;
            start_rebuild_for_tail(self);
            step_rebuild_for_tail(self, world, budget, metrics)?;
            return self.pop_pending(budget, metrics);
        }
        self.index_ready = true;
        self.incomplete = None;
        self.recheck_incomplete = IncompleteRecheck::Idle;
        self.advance_tail_chunk(world, budget, metrics)?;
        self.pop_pending(budget, metrics)
    }

    fn tail_has_active_work(&self) -> bool {
        !self.pending.is_empty()
            || self.validated_stamp.size() > self.known_end()
            || self.tail_deferred.is_some()
            || self.tail_reduce.is_some()
            || self.recheck_incomplete == IncompleteRecheck::Pending
    }

    fn handle_tail_stamp_change(&mut self, stamp: FileStamp) -> Option<()> {
        self.tail_deferred = None;
        self.tail_reduce = None;
        self.invalidate_dirty_index();
        self.source_cache.reset_for_stamp(stamp);
        if stamp.id() != self.file_id
            || stamp.size() < self.committed_end
            || stamp.size() > MAX_BYTES
        {
            return None;
        }
        if self.committed_end > 0 {
            let _ = self.take_dirty();
            self.prefix_verify = Some(VerifyPass::new(stamp, self.committed_end));
        } else {
            self.adopt_verified_stamp(stamp);
        }
        Some(())
    }

    pub(super) fn take_dirty(&self) -> bool {
        self.watch.as_ref().is_some_and(WatchSource::take)
    }

    pub(super) fn step_tail(
        &mut self,
        world: &mut InstallationWorld,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Option<Upserts> {
        self.page_cursor = None;
        self.page_builder = None;
        if self.prefix_verify.is_some() {
            let cur = self.at.stamp()?;
            if cur.id() != self.file_id || cur.size() < self.committed_end || cur.size() > MAX_BYTES
            {
                return None;
            }
            match self.verify_prefix_cut(cur, budget, metrics) {
                VerifyOutcome::Pending => return self.pop_pending(budget, metrics),
                VerifyOutcome::Verified(_) => {}
                VerifyOutcome::Failed => return None,
            }
        }
        if matches!(self.phase, StreamPhase::Rebuilding(_))
            || (!self.index_ready && self.committed_end > 0 && !self.pending.is_empty())
        {
            if !matches!(self.phase, StreamPhase::Rebuilding(_)) {
                start_rebuild_for_tail(self);
            }
            step_rebuild_for_tail(self, world, budget, metrics)?;
            return self.pop_pending(budget, metrics);
        }
        if self.tail_reduce.is_some() {
            self.resume_tail_reduce(world, budget, metrics)?;
            return self.pop_pending(budget, metrics);
        }
        if self.recheck_incomplete == IncompleteRecheck::Pending {
            return self.consume_verified_uncommitted(world, budget, metrics);
        }
        let woke = self.take_dirty();
        let draining = self.validated_stamp.size() > self.known_end()
            || self.tail_deferred.is_some()
            || self.tail_reduce.is_some();
        let stamp_moved = self.at.stamp().is_none_or(|st| st != self.validated_stamp);
        let periodic = self.periodic_poll_due() && !draining;
        self.idle = self.idle.saturating_add(1);
        if self.pending.len() < UPSERT_TURN_ITEMS && (woke || periodic || draining || stamp_moved) {
            let mode = if stamp_moved || periodic || (woke && !draining) {
                TailCheckMode::ForceHash
            } else {
                TailCheckMode::OnStampChange
            };
            self.poll_tail_file(world, mode, budget, metrics)?;
        }
        let out = self.pop_pending(budget, metrics)?;
        if self.tail_has_active_work() {
            self.idle = 0;
        }
        Some(out)
    }

    fn poll_tail_file(
        &mut self,
        world: &mut InstallationWorld,
        mode: TailCheckMode,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Option<()> {
        self.idle = 0;
        let cur = self.at.stamp()?;
        if cur.id() != self.file_id || cur.size() < self.committed_end || cur.size() > MAX_BYTES {
            return None;
        }
        let stamp_changed = cur != self.validated_stamp;
        if (mode == TailCheckMode::ForceHash || stamp_changed) && self.committed_end > 0 {
            let verified = match self.verify_prefix_cut(cur, budget, metrics) {
                VerifyOutcome::Pending => return Some(()),
                VerifyOutcome::Failed => return None,
                VerifyOutcome::Verified(v) => v,
            };
            if verified.size() <= self.committed_end || !budget.can_read_and_hash() {
                return Some(());
            }
        } else {
            if stamp_changed {
                self.adopt_verified_stamp(cur);
            }
            let need_tail = self.validated_stamp.size() > self.known_end()
                || self.tail_deferred.is_some()
                || self.recheck_incomplete == IncompleteRecheck::Pending
                || (self.incomplete.is_some()
                    && self.validated_stamp.size() > self.committed_end
                    && (mode == TailCheckMode::ForceHash || stamp_changed));
            if !need_tail || !budget.can_read_and_hash() {
                return Some(());
            }
        }
        self.recheck_incomplete = IncompleteRecheck::Idle;
        if !self.index_ready && self.committed_end > 0 {
            start_rebuild_for_tail(self);
            step_rebuild_for_tail(self, world, budget, metrics)?;
            return Some(());
        }
        self.index_ready = true;
        self.advance_tail_chunk(world, budget, metrics)
    }

    fn resume_tail_reduce(
        &mut self,
        world: &mut InstallationWorld,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Option<()> {
        let woke = self.index.dirty && self.take_dirty();
        let cur = self.at.stamp()?;
        if cur.id() != self.file_id || cur.size() < self.committed_end || cur.size() > MAX_BYTES {
            return None;
        }

        if cur != self.validated_stamp || woke {
            self.tail_reduce = None;
            self.tail_deferred = None;
            self.invalidate_dirty_index();
            self.source_cache.clear();
            return match self.verify_prefix_cut(cur, budget, metrics) {
                VerifyOutcome::Pending | VerifyOutcome::Verified(_) => Some(()),
                VerifyOutcome::Failed => None,
            };
        }
        let Some(pass) = self.tail_reduce.take() else {
            return Some(());
        };
        self.step_tail_reduce(world, pass, (budget, metrics))
    }

    fn step_tail_reduce(
        &mut self,
        world: &mut InstallationWorld,
        mut pass: RangeReducerPass,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> Option<()> {
        let route_meta = (
            &self.route.profile,
            self.route.session.as_str(),
            self.route.cwd.as_str(),
        );
        match pass.step(
            world,
            route_meta,
            (&self.at, &mut self.source_cache, &self.index),
            (budget, metrics),
        ) {
            RangeReduceStep::Pending => {
                self.tail_reduce = Some(pass);
                Some(())
            }
            RangeReduceStep::Done(red) => self.commit_tail_reduced(*red, pass, (budget, metrics)),
            RangeReduceStep::StampChanged(stamp) => self.handle_tail_stamp_change(stamp),
            RangeReduceStep::Incomplete { end, stamp } => {
                self.incomplete = Some(IncompleteWitness { end, stamp });
                Some(())
            }
            RangeReduceStep::CapacityExceeded if !self.pending.is_empty() => Some(()),
            RangeReduceStep::CapacityExceeded | RangeReduceStep::Failed => None,
        }
    }

    fn commit_tail_reduced(
        &mut self,
        red: ReducedRangeChunk,
        mut pass: RangeReducerPass,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> Option<()> {
        if self.pending.len().saturating_add(red.change_refs.len()) > MAX_PENDING_REVISIONS {
            return None;
        }
        let mut view = SourceView::file(
            &self.at,
            self.validated_stamp,
            &mut self.source_cache,
            budget,
            metrics,
        );
        let (meta, changes) = match red.resume_index(&mut self.index, &mut view, Some(&mut pass)) {
            Ok(pair) => pair,
            Err(SourceErr::StampChanged(stamp)) => return self.handle_tail_stamp_change(stamp),
            Err(SourceErr::Budget) => {
                self.tail_reduce = Some(pass);
                return Some(());
            }
            Err(SourceErr::Invalid) => return None,
        };
        for ch in &changes {
            self.sent = self.sent.saturating_add(1);
            let rev = PendingRevision::from_change(self.sent, ch)?;
            self.log.push_back(rev.order);
            self.pending.push_back(rev);
        }
        self.log.drain(..self.log.len().saturating_sub(MAX_LOG));
        self.prefix_hasher = meta.new_hasher;
        self.committed_end = meta.new_end;
        self.tail_deferred = meta.deferred;
        self.prefix_digest = digest_hex(&self.prefix_hasher);
        self.incomplete = meta.trailing_incomplete.map(|end| IncompleteWitness {
            end,
            stamp: meta.stamp,
        });
        #[cfg(test)]
        opening::observe_tail(self, &changes);
        Some(())
    }

    fn advance_tail_chunk(
        &mut self,
        world: &mut InstallationWorld,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Option<()> {
        let limit = self.validated_stamp.size();
        if limit <= self.committed_end && self.tail_deferred.is_none() {
            self.incomplete = None;
            return Some(());
        }
        let room = MAX_PENDING_REVISIONS.saturating_sub(self.pending.len());
        if room == 0 {
            return Some(());
        }
        let cursor = if let Some(def) = self.tail_deferred.take()
            && def.matches(self.validated_stamp, self.committed_end)
        {
            StreamFileCursor::from_deferred(self.file_id, def)
        } else {
            StreamFileCursor::new(
                self.file_id,
                self.validated_stamp,
                (self.committed_end, limit),
                &self.prefix_hasher,
            )
        };
        let owner_id = self.owner.map_or(0, |id| id.0);
        let limits = ReduceLimits {
            inline_changes: false,
            ..ReduceLimits::bounded(room, usize::MAX)
        };
        let pass = RangeReducerPass::new(
            cursor,
            &self.index,
            (owner_id, self.seat.clone()),
            self.stages.clone(),
        )
        .with_limits(limits);
        self.step_tail_reduce(world, pass, (budget, metrics))
    }
}
