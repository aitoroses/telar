use super::attach_transcript::{StampedBytes, Transcript};
use super::conversation_auth::Binding;
use super::conversation_endpoint::{Page, Upserts, WitnessStatus};
use super::conversation_history::Route;
use super::conversation_history_index::{
    CHUNK_BYTES, HistoryIndex, HistoryMetrics, MAX_BYTES, VerifyOutcome, VerifyPass,
    build_one_page, complete_chunk_cut, digest_hex, fold_one_item, fold_snapshot_items,
    item_id_order, read_bounded_chunk, reduce_chunk, verify_prefix_outside_lock,
};
use super::conversation_lifecycle::StreamOwner;
use super::runner_impl::InstallationWorld;
use core::mem;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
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

pub(super) struct OpenState {
    pub(super) high_water: u64,
    pub(super) read_offset: u64,
    pub(super) request: String,
    pub(super) verify: Option<VerifyPass>,
}

pub(super) struct ResumeState {
    pub(super) owner: StreamOwner,
    pub(super) from_off: u64,
    pub(super) request: String,
    pub(super) target_prefix: u64,
    pub(super) high_water: u64,
    pub(super) scan_offset: u64,
    pub(super) rebuild: RebuildMode,
    pub(super) prefix: PrefixCheck,
    pub(super) verify_hasher: Sha256,
    pub(super) staged_index: HistoryIndex,
    pub(super) staged_items: Vec<Value>,
    pub(super) staged_changes: Vec<Value>,
    pub(super) validated_stamp: FileStamp,
    pub(super) verify: Option<VerifyPass>,
}

pub(super) struct RebuildState {
    pub(super) scan_offset: u64,
    pub(super) target_prefix: u64,
    pub(super) verify_hasher: Sha256,
    pub(super) staged_index: HistoryIndex,
    pub(super) staged_items: Vec<Value>,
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
    pub(super) incomplete_end: u64,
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
            incomplete_end: 0,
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
            idle: 0,
            touched,
            phase: StreamPhase::Opening(Box::new(OpenState {
                high_water: stamp.size(),
                read_offset: 0,
                request,
                verify: None,
            })),
        })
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
            || self
                .at
                .stamp()
                .is_some_and(|st| st.size() > self.incomplete_end)
    }

    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        let items_b: usize = self.items.iter().map(|v| v.to_string().len()).sum();
        self.index.meta_bytes.saturating_add(items_b)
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
        self.pending.clear();
        self.index.clear_metadata();
        self.index_ready = false;
        self.incomplete_end = self.committed_end;
        self.phase = StreamPhase::Detached;
    }

    pub(super) fn verify_witness_outside_lock(&mut self, metrics: &mut HistoryMetrics) -> bool {
        if !matches!(self.phase, StreamPhase::Live | StreamPhase::Rebuilding(_)) {
            return false;
        }
        let Some(cur) = self.at.stamp() else {
            return false;
        };
        if cur == self.validated_stamp {
            return true;
        }
        if cur.id() != self.file_id || cur.size() < self.committed_end || cur.size() > MAX_BYTES {
            return false;
        }
        if self.committed_end == 0 {
            self.validated_stamp = cur;
            return true;
        }
        let Some(verified) = verify_prefix_outside_lock(
            &self.at,
            self.file_id,
            self.committed_end,
            &self.prefix_digest,
            metrics,
        ) else {
            return false;
        };
        self.validated_stamp = verified;
        true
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

    fn advance_open_chunk(
        &mut self,
        world: &mut InstallationWorld,
        o: &mut OpenState,
        metrics: &mut HistoryMetrics,
    ) -> Option<bool> {
        let StampedBytes { stamp, bytes: buf } =
            read_bounded_chunk(&self.at, self.file_id, o.read_offset, o.high_water, metrics)?;
        if stamp != self.validated_stamp {
            if stamp.id() != self.file_id
                || stamp.size() < o.read_offset
                || stamp.size() > MAX_BYTES
            {
                return None;
            }
            if o.read_offset > 0 {
                o.verify = Some(VerifyPass::new(stamp, o.read_offset));
                return Some(true);
            }
            self.validated_stamp = stamp;
            o.high_water = o.high_water.min(stamp.size());
        }
        let Some((cut, lines)) = complete_chunk_cut(&buf) else {
            self.incomplete_end = o
                .read_offset
                .saturating_add(u64::try_from(buf.len()).unwrap_or(u64::MAX));
            return Some(false);
        };
        let slice = buf.get(..cut)?;
        let route_meta = (
            &self.route.profile,
            self.route.session.as_str(),
            self.route.cwd.as_str(),
        );
        let changes = reduce_chunk(world, route_meta, (slice, lines), &mut self.index, metrics)?;
        fold_snapshot_items(&mut self.items, changes)?;
        self.prefix_hasher.update(slice);
        metrics.hash_bytes = metrics.hash_bytes.saturating_add(slice.len());
        o.read_offset = o
            .read_offset
            .saturating_add(u64::try_from(cut).unwrap_or(u64::MAX));
        self.committed_end = o.read_offset;
        self.prefix_digest = digest_hex(&self.prefix_hasher);
        let tail_has_nl = buf.get(cut..).is_some_and(|t| t.contains(&b'\n'));
        if !tail_has_nl && buf.len() < CHUNK_BYTES {
            let rem_len = buf.len().saturating_sub(cut);
            self.incomplete_end = self
                .committed_end
                .saturating_add(u64::try_from(rem_len).unwrap_or(u64::MAX));
        } else {
            self.incomplete_end = self.incomplete_end.max(self.committed_end);
        }
        let more = o.read_offset < o.high_water && (tail_has_nl || buf.len() >= CHUNK_BYTES);
        Some(more)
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
        self.incomplete_end = self
            .incomplete_end
            .max(o.high_water.min(self.validated_stamp.size()));
        self.page_cursor = (!first.complete).then(|| PageCursor {
            request: o.request,
            next_index,
            expected_cursor: first.cursor.clone(),
        });
        self.phase = StreamPhase::Live;
        OpenStep::Ready(first)
    }

    pub(super) fn begin_resume(&mut self, owner: StreamOwner, request: &str, from: &Value) -> bool {
        super::conversation_history_resume::begin_resume(self, owner, request, from)
    }

    pub(super) fn step_resume(
        &mut self,
        binding: &Binding,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
        touched: u64,
    ) -> ResumeStep {
        super::conversation_history_resume::step_resume(self, binding, world, metrics, touched)
    }

    pub(super) fn step_tail(
        &mut self,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
    ) -> Option<Upserts> {
        self.page_cursor = None;
        if let Some(mut pass) = self.tail_verify.take() {
            return match pass.step(&self.at, self.file_id, &self.prefix_digest, metrics) {
                VerifyOutcome::Pending => {
                    self.tail_verify = Some(pass);
                    Some(self.pop_pending())
                }
                VerifyOutcome::Verified(verified) => {
                    self.validated_stamp = verified;
                    Some(self.pop_pending())
                }
                VerifyOutcome::Failed => None,
            };
        }
        if matches!(self.phase, StreamPhase::Rebuilding(_)) {
            self.step_rebuild_for_tail(world, metrics)?;
            return Some(self.pop_pending());
        }
        let woke = self.watch.as_ref().is_some_and(FileDirty::take);
        self.idle = self.idle.saturating_add(1);
        let draining = self.validated_stamp.size() > self.incomplete_end;
        let periodic = self.idle >= POLL && !draining && self.pending.is_empty();
        let need_check = self.pending.len() < UPSERT_TURN_ITEMS && (woke || periodic || draining);
        if need_check {
            let mode = if woke || periodic {
                TailCheckMode::ForceHash
            } else {
                TailCheckMode::OnStampChange
            };
            self.poll_tail_file(world, mode, metrics)?;
        }
        let out = self.pop_pending();
        if !self.pending.is_empty() || self.validated_stamp.size() > self.incomplete_end {
            self.idle = 0;
        }
        Some(out)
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
        if (mode == TailCheckMode::ForceHash || stamp_changed) && self.committed_end > 0 {
            let mut pass = VerifyPass::new(cur, self.committed_end);
            return match pass.step(&self.at, self.file_id, &self.prefix_digest, metrics) {
                VerifyOutcome::Pending => {
                    self.tail_verify = Some(pass);
                    Some(())
                }
                VerifyOutcome::Verified(verified) => {
                    self.validated_stamp = verified;
                    Some(())
                }
                VerifyOutcome::Failed => None,
            };
        }
        self.validated_stamp = cur;
        if self.validated_stamp.size() <= self.incomplete_end {
            return Some(());
        }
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
        }));
    }

    fn apply_rebuild_chunk(
        &self,
        rb: &mut RebuildState,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
    ) -> Option<()> {
        let chunk = read_bounded_chunk(
            &self.at,
            self.file_id,
            rb.scan_offset,
            rb.target_prefix,
            metrics,
        )?;
        let (cut, lines) = complete_chunk_cut(&chunk.bytes)?;
        let slice = chunk.bytes.get(..cut)?;
        let route_meta = (
            &self.route.profile,
            self.route.session.as_str(),
            self.route.cwd.as_str(),
        );
        let changes = reduce_chunk(
            world,
            route_meta,
            (slice, lines),
            &mut rb.staged_index,
            metrics,
        )?;
        fold_snapshot_items(&mut rb.staged_items, changes)?;
        rb.verify_hasher.update(slice);
        metrics.hash_bytes = metrics.hash_bytes.saturating_add(slice.len());
        rb.scan_offset = rb
            .scan_offset
            .saturating_add(u64::try_from(cut).unwrap_or(u64::MAX));
        Some(())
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

    fn advance_tail_chunk(
        &mut self,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
    ) -> Option<()> {
        let limit = self.validated_stamp.size();
        let chunk = read_bounded_chunk(&self.at, self.file_id, self.committed_end, limit, metrics)?;
        let Some((cut, lines)) = complete_chunk_cut(&chunk.bytes) else {
            self.incomplete_end = self
                .committed_end
                .saturating_add(u64::try_from(chunk.bytes.len()).unwrap_or(u64::MAX));
            return Some(());
        };
        let slice = chunk.bytes.get(..cut)?;
        let route_meta = (
            &self.route.profile,
            self.route.session.as_str(),
            self.route.cwd.as_str(),
        );
        let changes = reduce_chunk(world, route_meta, (slice, lines), &mut self.index, metrics)?;
        for item in changes {
            let (id, order) = item_id_order(&item)?;
            fold_one_item(&mut self.items, &item, &id, order)?;
            self.sent = self.sent.saturating_add(1);
            self.log.push_back((id, order));
            self.pending.push_back((self.cursor(self.sent), item));
        }
        self.log.drain(..self.log.len().saturating_sub(MAX_LOG));
        self.prefix_hasher.update(slice);
        metrics.hash_bytes = metrics.hash_bytes.saturating_add(slice.len());
        self.committed_end = self
            .committed_end
            .saturating_add(u64::try_from(cut).unwrap_or(u64::MAX));
        self.prefix_digest = digest_hex(&self.prefix_hasher);
        let tail_has_nl = chunk.bytes.get(cut..).is_some_and(|t| t.contains(&b'\n'));
        if !tail_has_nl && chunk.bytes.len() < CHUNK_BYTES {
            let rem_len = chunk.bytes.len().saturating_sub(cut);
            self.incomplete_end = self
                .committed_end
                .saturating_add(u64::try_from(rem_len).unwrap_or(u64::MAX));
        } else {
            self.incomplete_end = self.incomplete_end.max(self.committed_end);
        }
        Some(())
    }
}
