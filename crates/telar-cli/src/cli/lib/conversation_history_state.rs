use super::attach_transcript::Transcript;
use super::conversation_auth::Binding;
use super::conversation_endpoint::{Page, Upserts, WitnessStatus};
use super::conversation_history::Route;
use super::conversation_history_index::{
    CHUNK_BYTES, ChunkLines, ChunkStep, EnvelopeSizing, HistoryIndex, HistoryMetrics, LineSpill,
    MAX_BYTES, VerifyOutcome, VerifyPass, build_one_page, digest_hex, fold_one_item,
    fold_snapshot_items, item_id_order, read_chunk_step, reduce_chunk,
};
use super::conversation_lifecycle::StreamOwner;
use super::runner_impl::InstallationWorld;
use core::mem;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use telar_powers::files::{FileDirty, FileIdentity, FileStamp};

pub(super) const MAX_LOG: usize = 256;
pub(super) const POLL: u32 = 50;
pub(super) const UPSERT_TURN_BYTES: usize = 524_288;
pub(super) const UPSERT_TURN_ITEMS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TailCheckMode {
    OnStampChange,
    ForceHash,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RebuildMode {
    HashOnly,
    RebuildIndex,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PrefixCheck {
    Pending,
    Verified,
}

#[derive(Debug, Clone)]
pub(super) struct PageCursor {
    pub(super) request: String,
    pub(super) next_index: usize,
    pub(super) expected_cursor: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IncompleteRecheck {
    Idle,
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SeedPhase {
    Pending,
    Draining,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct IncompleteWitness {
    pub(super) end: u64,
    pub(super) stamp: FileStamp,
}

pub(super) struct OpenState {
    pub(super) high_water: u64,
    pub(super) read_offset: u64,
    pub(super) request: String,
    pub(super) verify: Option<VerifyPass>,
    pub(super) spill: Option<LineSpill>,
}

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
    pub(super) staged_items: Vec<Value>,
    pub(super) staged_log: VecDeque<(String, usize)>,
    pub(super) staged_sent: u64,
    pub(super) delta_item_bytes: BTreeMap<usize, usize>,
    pub(super) delta_total_bytes: usize,
    pub(super) envelope: EnvelopeSizing,
    pub(super) seed_queue: VecDeque<usize>,
    pub(super) seed_phase: SeedPhase,
    pub(super) validated_stamp: FileStamp,
    pub(super) verify: Option<VerifyPass>,
    pub(super) spill: Option<LineSpill>,
    pub(super) incomplete: Option<IncompleteWitness>,
}

pub(super) struct RebuildState {
    pub(super) scan_offset: u64,
    pub(super) target_prefix: u64,
    pub(super) verify_hasher: Sha256,
    pub(super) staged_index: HistoryIndex,
    pub(super) staged_items: Vec<Value>,
    pub(super) spill: Option<LineSpill>,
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

pub(super) enum StampCheck {
    Clean,
    Pending,
    Failed,
}

pub(super) struct Stream {
    pub(super) owner: Option<StreamOwner>,
    pub(super) route: Route,
    pub(super) version: u64,
    pub(super) epoch: String,
    pub(super) at: Transcript,
    pub(super) watch: Option<FileDirty>,
    pub(super) file_id: FileIdentity,
    pub(super) validated_stamp: FileStamp,
    pub(super) committed_end: u64,
    pub(super) incomplete: Option<IncompleteWitness>,
    pub(super) recheck_incomplete: IncompleteRecheck,
    pub(super) prefix_hasher: Sha256,
    pub(super) prefix_digest: String,
    pub(super) index: HistoryIndex,
    pub(super) index_ready: bool,
    pub(super) items: Vec<Value>,
    pub(super) pending: VecDeque<(Value, Value)>,
    pub(super) sent: u64,
    pub(super) log: VecDeque<(String, usize)>,
    pub(super) page_cursor: Option<PageCursor>,
    pub(super) tail_verify: Option<VerifyPass>,
    pub(super) send_verify: Option<VerifyPass>,
    pub(super) tail_spill: Option<LineSpill>,
    pub(super) idle: u32,
    pub(super) touched: u64,
    pub(super) phase: StreamPhase,
}

impl Stream {
    pub(super) fn begin_open(
        owner: StreamOwner,
        route: Route,
        (version, touched): (u64, u64),
        (epoch, request): (String, String),
    ) -> Option<Self> {
        let at = Transcript::locate(&route.root, &route.path)?;
        let watch = at.watch()?;
        let stamp = at.stamp()?;
        if stamp.size() > MAX_BYTES {
            return None;
        }
        let hasher = Sha256::new();
        let empty_digest = digest_hex(&hasher);
        Some(Self {
            owner: Some(owner),
            route,
            version,
            epoch,
            at,
            watch: Some(watch),
            file_id: stamp.id(),
            validated_stamp: stamp,
            committed_end: 0,
            incomplete: None,
            recheck_incomplete: IncompleteRecheck::Idle,
            prefix_hasher: hasher,
            prefix_digest: empty_digest,
            index: HistoryIndex::default(),
            index_ready: false,
            items: Vec::new(),
            pending: VecDeque::new(),
            sent: 0,
            log: VecDeque::new(),
            page_cursor: None,
            tail_verify: None,
            send_verify: None,
            tail_spill: None,
            idle: 0,
            touched,
            phase: StreamPhase::Opening(Box::new(OpenState {
                high_water: stamp.size(),
                read_offset: 0,
                request,
                verify: None,
                spill: None,
            })),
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

    pub(super) fn has_pending_work(&self) -> bool {
        matches!(
            self.phase,
            StreamPhase::Opening(_) | StreamPhase::Resuming(_) | StreamPhase::Rebuilding(_)
        ) || !self.pending.is_empty()
            || self.tail_verify.is_some()
            || self.send_verify.is_some()
            || self.tail_spill.is_some()
            || self.recheck_incomplete == IncompleteRecheck::Pending
            || self.at.stamp().is_some_and(|st| {
                st.size() > self.known_end() || self.incomplete.is_some_and(|w| st != w.stamp)
            })
    }

    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        let items_b: usize = self.items.iter().map(|v| v.to_string().len()).sum();
        let spill_b = self
            .tail_spill
            .as_ref()
            .map_or(0, LineSpill::retained_bytes);
        let phase_spill_b = match &self.phase {
            StreamPhase::Opening(o) => o.spill.as_ref().map_or(0, LineSpill::retained_bytes),
            StreamPhase::Resuming(r) => r.spill.as_ref().map_or(0, LineSpill::retained_bytes),
            StreamPhase::Rebuilding(rb) => rb.spill.as_ref().map_or(0, LineSpill::retained_bytes),
            StreamPhase::Live | StreamPhase::Detached => 0,
        };
        self.index
            .meta_bytes
            .saturating_add(items_b)
            .saturating_add(spill_b)
            .saturating_add(phase_spill_b)
    }

    pub(super) fn pop_page(
        &mut self,
        owner: StreamOwner,
        binding: &Binding,
        from: &Value,
        metrics: &mut HistoryMetrics,
    ) -> Option<Page> {
        let pc = self.page_cursor.as_ref()?;
        let ok = self.owner == Some(owner)
            && matches!(self.phase, StreamPhase::Live)
            && self.route.generation == binding.generation
            && self.watch.is_some()
            && pc.expected_cursor == *from;
        if !ok {
            return None;
        }
        let req = pc.request.clone();
        let start_idx = pc.next_index;
        let (page, next_index) = build_one_page(
            binding,
            (&req, &self.epoch),
            &self.items,
            start_idx,
            metrics,
        )?;
        self.page_cursor = (!page.complete).then(|| PageCursor {
            request: req,
            next_index,
            expected_cursor: page.cursor.clone(),
        });
        Some(page)
    }

    pub(super) fn pop_pending(&mut self) -> Upserts {
        let mut out = Vec::new();
        let mut bytes = 0_usize;
        while out.len() < UPSERT_TURN_ITEMS {
            let Some((_, next_item)) = self.pending.front() else {
                break;
            };
            let est = next_item.to_string().len().saturating_add(256);
            if !out.is_empty() && bytes.saturating_add(est) > UPSERT_TURN_BYTES {
                break;
            }
            if let Some(pair) = self.pending.pop_front() {
                bytes = bytes.saturating_add(est);
                out.push(pair);
            }
        }
        out
    }

    pub(super) fn detach(&mut self, touched: u64) {
        self.owner = None;
        self.watch = None;
        self.touched = touched;
        self.items.clear();
        self.page_cursor = None;
        self.tail_verify = None;
        self.send_verify = None;
        self.tail_spill = None;
        self.pending.clear();
        self.index.clear_metadata();
        self.index_ready = false;
        self.incomplete = None;
        self.recheck_incomplete = IncompleteRecheck::Idle;
        self.phase = StreamPhase::Detached;
    }

    pub(super) fn step_send_witness(&mut self, metrics: &mut HistoryMetrics) -> WitnessStatus {
        if !matches!(self.phase, StreamPhase::Live | StreamPhase::Rebuilding(_)) {
            return WitnessStatus::Invalid;
        }
        if let Some(mut pass) = self.send_verify.take() {
            return match pass.step(&self.at, self.file_id, &self.prefix_digest, metrics) {
                VerifyOutcome::Pending => {
                    self.send_verify = Some(pass);
                    WitnessStatus::Pending
                }
                VerifyOutcome::Verified(verified) => {
                    self.validated_stamp = verified;
                    WitnessStatus::Valid
                }
                VerifyOutcome::Failed => WitnessStatus::Invalid,
            };
        }
        let Some(cur) = self.at.stamp() else {
            return WitnessStatus::Invalid;
        };
        if cur.id() != self.file_id || cur.size() < self.committed_end || cur.size() > MAX_BYTES {
            return WitnessStatus::Invalid;
        }
        if cur == self.validated_stamp {
            return WitnessStatus::Valid;
        }
        if self.committed_end == 0 {
            self.validated_stamp = cur;
            return WitnessStatus::Valid;
        }
        let mut pass = VerifyPass::new(cur, self.committed_end);
        match pass.step(&self.at, self.file_id, &self.prefix_digest, metrics) {
            VerifyOutcome::Pending => {
                self.send_verify = Some(pass);
                WitnessStatus::Pending
            }
            VerifyOutcome::Verified(verified) => {
                self.validated_stamp = verified;
                WitnessStatus::Valid
            }
            VerifyOutcome::Failed => WitnessStatus::Invalid,
        }
    }

    pub(super) fn step_open(
        &mut self,
        binding: &Binding,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
    ) -> OpenStep {
        let StreamPhase::Opening(mut o) = mem::replace(&mut self.phase, StreamPhase::Detached)
        else {
            return OpenStep::Failed;
        };
        match self.reconcile_open_stamp(&mut o, metrics) {
            StampCheck::Clean => {}
            StampCheck::Pending => {
                self.phase = StreamPhase::Opening(o);
                return OpenStep::Pending;
            }
            StampCheck::Failed => return OpenStep::Failed,
        }
        if o.read_offset < o.high_water {
            match self.advance_open_chunk(world, &mut o, metrics) {
                Some(true) => {
                    self.phase = StreamPhase::Opening(o);
                    return OpenStep::Pending;
                }
                Some(false) => {}
                None => return OpenStep::Failed,
            }
        }
        self.finish_open(binding, o, metrics)
    }

    fn reconcile_open_stamp(
        &mut self,
        o: &mut OpenState,
        metrics: &mut HistoryMetrics,
    ) -> StampCheck {
        if let Some(mut pass) = o.verify.take() {
            return match pass.step(&self.at, self.file_id, &self.prefix_digest, metrics) {
                VerifyOutcome::Pending => {
                    o.verify = Some(pass);
                    StampCheck::Pending
                }
                VerifyOutcome::Verified(ok) => {
                    self.validated_stamp = ok;
                    o.high_water = o.high_water.min(ok.size());
                    StampCheck::Pending
                }
                VerifyOutcome::Failed => StampCheck::Failed,
            };
        }
        let Some(cur) = self.at.stamp() else {
            return StampCheck::Failed;
        };
        if cur.id() != self.file_id || cur.size() < o.read_offset || cur.size() > MAX_BYTES {
            return StampCheck::Failed;
        }
        if cur == self.validated_stamp {
            return StampCheck::Clean;
        }
        o.spill = None;
        if o.read_offset == 0 {
            self.validated_stamp = cur;
            o.high_water = o.high_water.min(cur.size());
            return StampCheck::Clean;
        }
        let mut pass = VerifyPass::new(cur, o.read_offset);
        match pass.step(&self.at, self.file_id, &self.prefix_digest, metrics) {
            VerifyOutcome::Pending => {
                o.verify = Some(pass);
                StampCheck::Pending
            }
            VerifyOutcome::Verified(ok) => {
                self.validated_stamp = ok;
                o.high_water = o.high_water.min(ok.size());
                StampCheck::Pending
            }
            VerifyOutcome::Failed => StampCheck::Failed,
        }
    }

    fn handle_open_stamp_change(&mut self, o: &mut OpenState, stamp: FileStamp) -> Option<bool> {
        o.spill = None;
        if stamp.id() != self.file_id || stamp.size() < o.read_offset || stamp.size() > MAX_BYTES {
            return None;
        }
        if o.read_offset > 0 {
            o.verify = Some(VerifyPass::new(stamp, o.read_offset));
            return Some(true);
        }
        self.validated_stamp = stamp;
        o.high_water = o.high_water.min(stamp.size());
        Some(true)
    }

    fn apply_open_lines(
        &mut self,
        world: &mut InstallationWorld,
        o: &mut OpenState,
        cl: ChunkLines,
        metrics: &mut HistoryMetrics,
    ) -> Option<bool> {
        if cl.stamp != self.validated_stamp {
            return self.handle_open_stamp_change(o, cl.stamp);
        }
        let slice = cl.bytes.get(..cl.cut)?;
        let route_meta = (
            &self.route.profile,
            self.route.session.as_str(),
            self.route.cwd.as_str(),
        );
        let changes = reduce_chunk(
            world,
            route_meta,
            (slice, cl.lines),
            &mut self.index,
            metrics,
        )?;
        fold_snapshot_items(&mut self.items, changes)?;
        self.prefix_hasher = cl.new_hasher;
        o.read_offset = cl.new_end;
        self.committed_end = cl.new_end;
        self.prefix_digest = digest_hex(&self.prefix_hasher);
        self.incomplete = cl.trailing_incomplete.map(|end| IncompleteWitness {
            end,
            stamp: cl.stamp,
        });
        Some(cl.has_more_before_limit)
    }

    fn advance_open_chunk(
        &mut self,
        world: &mut InstallationWorld,
        o: &mut OpenState,
        metrics: &mut HistoryMetrics,
    ) -> Option<bool> {
        match read_chunk_step(
            &self.at,
            self.file_id,
            (o.read_offset, o.high_water),
            (&mut o.spill, &self.prefix_hasher),
            metrics,
        ) {
            ChunkStep::Spilled(stamp) => {
                if stamp == self.validated_stamp {
                    Some(true)
                } else {
                    self.handle_open_stamp_change(o, stamp)
                }
            }
            ChunkStep::Incomplete { end, stamp } => {
                if stamp == self.validated_stamp {
                    self.incomplete = Some(IncompleteWitness { end, stamp });
                    Some(false)
                } else {
                    self.handle_open_stamp_change(o, stamp)
                }
            }
            ChunkStep::Lines(cl) => self.apply_open_lines(world, o, cl, metrics),
            ChunkStep::Invalid => None,
        }
    }

    fn finish_open(
        &mut self,
        binding: &Binding,
        mut o: Box<OpenState>,
        metrics: &mut HistoryMetrics,
    ) -> OpenStep {
        match self.reconcile_open_stamp(&mut o, metrics) {
            StampCheck::Clean => {}
            StampCheck::Pending => {
                self.phase = StreamPhase::Opening(o);
                return OpenStep::Pending;
            }
            StampCheck::Failed => return OpenStep::Failed,
        }
        let Some((first, next_index)) =
            build_one_page(binding, (&o.request, &self.epoch), &self.items, 0, metrics)
        else {
            return OpenStep::Failed;
        };
        let Ok(sent) = u64::try_from(self.items.len()) else {
            return OpenStep::Failed;
        };
        self.sent = sent;
        self.index_ready = true;
        self.page_cursor = (!first.complete).then(|| PageCursor {
            request: o.request,
            next_index,
            expected_cursor: first.cursor.clone(),
        });
        self.phase = StreamPhase::Live;
        OpenStep::Ready(first)
    }

    pub(super) fn begin_resume(
        &mut self,
        target: (&Binding, StreamOwner, &str),
        from: &Value,
        metrics: &mut HistoryMetrics,
    ) -> bool {
        super::conversation_history_resume::begin_resume(self, target, from, metrics)
    }

    pub(super) fn step_resume(
        &mut self,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
        touched: u64,
    ) -> ResumeStep {
        super::conversation_history_resume::step_resume(self, world, metrics, touched)
    }

    const fn mark_recheck_if_uncommitted(&mut self, verified: FileStamp) {
        if verified.size() <= self.committed_end {
            self.incomplete = None;
            self.recheck_incomplete = IncompleteRecheck::Idle;
        } else {
            self.recheck_incomplete = IncompleteRecheck::Pending;
        }
    }

    fn step_active_tail_verify(
        &mut self,
        mut pass: VerifyPass,
        metrics: &mut HistoryMetrics,
    ) -> Option<Upserts> {
        match pass.step(&self.at, self.file_id, &self.prefix_digest, metrics) {
            VerifyOutcome::Pending => {
                self.tail_verify = Some(pass);
                Some(self.pop_pending())
            }
            VerifyOutcome::Verified(verified) => {
                self.validated_stamp = verified;
                self.mark_recheck_if_uncommitted(verified);
                Some(self.pop_pending())
            }
            VerifyOutcome::Failed => None,
        }
    }

    fn consume_verified_uncommitted(
        &mut self,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
    ) -> Option<Upserts> {
        let cur = self.at.stamp()?;
        if cur.id() != self.file_id || cur.size() < self.committed_end || cur.size() > MAX_BYTES {
            return None;
        }
        self.recheck_incomplete = IncompleteRecheck::Idle;
        self.idle = 0;
        if cur != self.validated_stamp {
            self.tail_spill = None;
            if self.committed_end > 0 && !self.run_tail_verify(cur, metrics)? {
                return Some(self.pop_pending());
            }
            self.validated_stamp = cur;
        }
        if self.validated_stamp.size() <= self.committed_end {
            self.incomplete = None;
            return Some(self.pop_pending());
        }
        if !self.index_ready && self.committed_end > 0 {
            self.start_rebuild_for_tail();
            self.step_rebuild_for_tail(world, metrics)?;
            return Some(self.pop_pending());
        }
        self.index_ready = true;
        self.incomplete = None;
        self.advance_tail_chunk(world, metrics)?;
        Some(self.pop_pending())
    }

    pub(super) fn step_tail(
        &mut self,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
    ) -> Option<Upserts> {
        self.page_cursor = None;
        if let Some(pass) = self.tail_verify.take() {
            return self.step_active_tail_verify(pass, metrics);
        }
        if matches!(self.phase, StreamPhase::Rebuilding(_)) {
            self.step_rebuild_for_tail(world, metrics)?;
            return Some(self.pop_pending());
        }
        if self.recheck_incomplete == IncompleteRecheck::Pending {
            return self.consume_verified_uncommitted(world, metrics);
        }
        let woke = self.watch.as_ref().is_some_and(FileDirty::take);
        self.idle = self.idle.saturating_add(1);
        let draining = self.validated_stamp.size() > self.known_end() || self.tail_spill.is_some();
        let stamp_moved = self.at.stamp().is_some_and(|st| {
            st != self.validated_stamp
                && (st.size() > self.known_end() || self.incomplete.is_some_and(|w| st != w.stamp))
        });
        let periodic = self.idle >= POLL && !draining && self.pending.is_empty();
        if self.pending.len() < UPSERT_TURN_ITEMS && (woke || periodic || draining || stamp_moved) {
            let mode = if woke || periodic || stamp_moved {
                TailCheckMode::ForceHash
            } else {
                TailCheckMode::OnStampChange
            };
            self.poll_tail_file(world, mode, metrics)?;
        }
        let out = self.pop_pending();
        if !self.pending.is_empty()
            || self.validated_stamp.size() > self.known_end()
            || self.tail_spill.is_some()
            || self.recheck_incomplete == IncompleteRecheck::Pending
        {
            self.idle = 0;
        }
        Some(out)
    }

    fn run_tail_verify(&mut self, cur: FileStamp, metrics: &mut HistoryMetrics) -> Option<bool> {
        let mut pass = VerifyPass::new(cur, self.committed_end);
        match pass.step(&self.at, self.file_id, &self.prefix_digest, metrics) {
            VerifyOutcome::Pending => {
                self.tail_verify = Some(pass);
                Some(false)
            }
            VerifyOutcome::Verified(verified) => {
                self.validated_stamp = verified;
                let chunk_u64 = u64::try_from(CHUNK_BYTES).unwrap_or(u64::MAX);
                let fits_same_turn = self.index_ready
                    && verified.size() > self.committed_end
                    && verified.size() <= chunk_u64;
                if fits_same_turn {
                    Some(true)
                } else {
                    self.mark_recheck_if_uncommitted(verified);
                    Some(false)
                }
            }
            VerifyOutcome::Failed => None,
        }
    }

    fn poll_tail_file(
        &mut self,
        world: &mut InstallationWorld,
        mode: TailCheckMode,
        metrics: &mut HistoryMetrics,
    ) -> Option<()> {
        self.idle = 0;
        let cur = self.at.stamp()?;
        if cur.id() != self.file_id || cur.size() < self.committed_end || cur.size() > MAX_BYTES {
            return None;
        }
        let stamp_changed = cur != self.validated_stamp;
        if stamp_changed {
            self.tail_spill = None;
        }
        if (mode == TailCheckMode::ForceHash || stamp_changed) && self.committed_end > 0 {
            if !self.run_tail_verify(cur, metrics)? {
                return Some(());
            }
        } else {
            self.validated_stamp = cur;
            let need_tail = self.validated_stamp.size() > self.known_end()
                || self.tail_spill.is_some()
                || self.recheck_incomplete == IncompleteRecheck::Pending
                || (self.incomplete.is_some()
                    && self.validated_stamp.size() > self.committed_end
                    && (mode == TailCheckMode::ForceHash || stamp_changed));
            if !need_tail {
                return Some(());
            }
        }
        self.recheck_incomplete = IncompleteRecheck::Idle;
        if !self.index_ready && self.committed_end > 0 {
            self.start_rebuild_for_tail();
            self.step_rebuild_for_tail(world, metrics)?;
            return Some(());
        }
        self.index_ready = true;
        self.advance_tail_chunk(world, metrics)
    }

    fn start_rebuild_for_tail(&mut self) {
        if self.committed_end == 0 {
            self.index_ready = true;
            return;
        }
        self.phase = StreamPhase::Rebuilding(Box::new(RebuildState {
            scan_offset: 0,
            target_prefix: self.committed_end,
            verify_hasher: Sha256::new(),
            staged_index: HistoryIndex::default(),
            staged_items: Vec::new(),
            spill: None,
        }));
    }

    fn apply_rebuild_chunk(
        &self,
        rb: &mut RebuildState,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
    ) -> Option<()> {
        match read_chunk_step(
            &self.at,
            self.file_id,
            (rb.scan_offset, rb.target_prefix),
            (&mut rb.spill, &rb.verify_hasher),
            metrics,
        ) {
            ChunkStep::Spilled(_) => Some(()),
            ChunkStep::Lines(cl) => {
                let slice = cl.bytes.get(..cl.cut)?;
                let route_meta = (
                    &self.route.profile,
                    self.route.session.as_str(),
                    self.route.cwd.as_str(),
                );
                let changes = reduce_chunk(
                    world,
                    route_meta,
                    (slice, cl.lines),
                    &mut rb.staged_index,
                    metrics,
                )?;
                fold_snapshot_items(&mut rb.staged_items, changes)?;
                rb.verify_hasher = cl.new_hasher;
                rb.scan_offset = cl.new_end;
                Some(())
            }
            ChunkStep::Incomplete { .. } | ChunkStep::Invalid => None,
        }
    }

    fn step_rebuild_for_tail(
        &mut self,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
    ) -> Option<()> {
        let StreamPhase::Rebuilding(mut rb) = mem::replace(&mut self.phase, StreamPhase::Live)
        else {
            return Some(());
        };
        let cur = self.at.stamp()?;
        if cur.id() != self.file_id || cur.size() < self.committed_end || cur.size() > MAX_BYTES {
            return None;
        }
        if cur != self.validated_stamp && self.committed_end > 0 {
            rb.spill = None;
            self.phase = StreamPhase::Rebuilding(rb);
            self.tail_verify = Some(VerifyPass::new(cur, self.committed_end));
            return Some(());
        }
        self.apply_rebuild_chunk(&mut rb, world, metrics)?;
        if rb.scan_offset < rb.target_prefix {
            self.phase = StreamPhase::Rebuilding(rb);
            return Some(());
        }
        if digest_hex(&rb.verify_hasher) != self.prefix_digest {
            return None;
        }
        self.index = rb.staged_index;
        self.items = rb.staged_items;
        self.index_ready = true;
        self.phase = StreamPhase::Live;
        Some(())
    }

    fn apply_tail_lines(
        &mut self,
        world: &mut InstallationWorld,
        cl: ChunkLines,
        metrics: &mut HistoryMetrics,
    ) -> Option<()> {
        if cl.stamp != self.validated_stamp {
            if self.committed_end > 0 {
                self.tail_verify = Some(VerifyPass::new(cl.stamp, self.committed_end));
            } else {
                self.validated_stamp = cl.stamp;
            }
            return Some(());
        }
        let slice = cl.bytes.get(..cl.cut)?;
        let route_meta = (
            &self.route.profile,
            self.route.session.as_str(),
            self.route.cwd.as_str(),
        );
        let changes = reduce_chunk(
            world,
            route_meta,
            (slice, cl.lines),
            &mut self.index,
            metrics,
        )?;
        for item in changes {
            let (id, order) = item_id_order(&item)?;
            fold_one_item(&mut self.items, &item, &id, order)?;
            self.sent = self.sent.saturating_add(1);
            self.log.push_back((id, order));
            self.pending.push_back((self.cursor(self.sent), item));
        }
        self.log.drain(..self.log.len().saturating_sub(MAX_LOG));
        self.prefix_hasher = cl.new_hasher;
        self.committed_end = cl.new_end;
        self.prefix_digest = digest_hex(&self.prefix_hasher);
        self.incomplete = cl.trailing_incomplete.map(|end| IncompleteWitness {
            end,
            stamp: cl.stamp,
        });
        Some(())
    }

    fn advance_tail_chunk(
        &mut self,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
    ) -> Option<()> {
        let limit = self.validated_stamp.size();
        if limit <= self.committed_end {
            self.incomplete = None;
            return Some(());
        }
        match read_chunk_step(
            &self.at,
            self.file_id,
            (self.committed_end, limit),
            (&mut self.tail_spill, &self.prefix_hasher),
            metrics,
        ) {
            ChunkStep::Spilled(stamp) => {
                if stamp != self.validated_stamp {
                    self.tail_spill = None;
                }
                Some(())
            }
            ChunkStep::Incomplete { end, stamp } => {
                self.incomplete = Some(IncompleteWitness { end, stamp });
                Some(())
            }
            ChunkStep::Lines(cl) => self.apply_tail_lines(world, cl, metrics),
            ChunkStep::Invalid => None,
        }
    }
}
