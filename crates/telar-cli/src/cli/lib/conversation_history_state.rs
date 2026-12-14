use super::attach_transcript::{StampedBytes, Transcript};
use super::conversation_auth::Binding;
use super::conversation_endpoint::{Page, Upserts};
use super::conversation_history::Route;
use super::conversation_history_index::{
    CHUNK_BYTES, HASH_CHUNK_BYTES, HistoryIndex, HistoryMetrics, complete_chunk_cut, cut_pages,
    digest_hex, read_bounded_chunk, reduce_chunk, verify_prefix_full,
};
pub(super) use super::conversation_history_index::{MAX_BYTES, PAGE_BYTES, frame_bytes};
use super::conversation_lifecycle::StreamOwner;
use super::runner_impl::InstallationWorld;
use core::mem;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, VecDeque};
use telar_powers::files::{FileDirty, FileIdentity, FileStamp};

pub(super) const MAX_LOG: usize = 256;
pub(super) const POLL: u32 = 50;
pub(super) const UPSERT_TURN_BYTES: usize = 524_288;
pub(super) const UPSERT_TURN_ITEMS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum VerifyMode {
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
}

impl ResumeState {
    fn reset_with_rebuild(&mut self, stamp: FileStamp) {
        self.rebuild = RebuildMode::RebuildIndex;
        self.high_water = stamp.size();
        self.validated_stamp = stamp;
        self.scan_offset = 0;
        self.prefix = PrefixCheck::Pending;
        self.verify_hasher = Sha256::new();
        self.staged_index.clear_metadata();
        self.staged_items.clear();
        self.staged_changes.clear();
    }
}

pub(super) struct RebuildState {
    pub(super) scan_offset: u64,
    pub(super) target_prefix: u64,
    pub(super) verify_hasher: Sha256,
    pub(super) staged_index: HistoryIndex,
    pub(super) staged_items: Vec<Value>,
}

pub(super) enum StreamPhase {
    Opening {
        high_water: u64,
        read_offset: u64,
        request: String,
    },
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
    pub(super) prefix_hasher: Sha256,
    pub(super) prefix_digest: String,
    pub(super) index: HistoryIndex,
    pub(super) index_ready: bool,
    pub(super) items: Vec<Value>,
    pub(super) pending: VecDeque<(Value, Value)>,
    pub(super) sent: u64,
    pub(super) log: VecDeque<(String, usize)>,
    pub(super) pages: (Vec<Page>, Option<Value>),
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
            prefix_hasher: hasher,
            prefix_digest: empty_digest,
            index: HistoryIndex::default(),
            index_ready: false,
            items: Vec::new(),
            pending: VecDeque::new(),
            sent: 0,
            log: VecDeque::new(),
            pages: (Vec::new(), None),
            idle: POLL,
            touched,
            phase: StreamPhase::Opening {
                high_water: stamp.size(),
                read_offset: 0,
                request,
            },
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
            StreamPhase::Opening { .. } | StreamPhase::Resuming(_) | StreamPhase::Rebuilding(_)
        ) || !self.pending.is_empty()
            || self
                .at
                .stamp()
                .is_some_and(|st| st.size() > self.committed_end)
    }

    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        let items_b: usize = self.items.iter().map(|v| v.to_string().len()).sum();
        self.index.meta_bytes.saturating_add(items_b)
    }

    pub(super) fn pop_page(
        &mut self,
        owner: StreamOwner,
        generation: &str,
        from: &Value,
    ) -> Option<Page> {
        let ok = self.owner == Some(owner)
            && matches!(self.phase, StreamPhase::Live)
            && self.route.generation == generation
            && self.watch.is_some()
            && self.pages.1.as_ref() == Some(from);
        let p = ok.then(|| self.pages.0.pop()).flatten()?;
        self.pages.1 = (!p.complete).then(|| p.cursor.clone());
        Some(p)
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
        self.pages = (Vec::new(), None);
        self.pending.clear();
        self.index.clear_metadata();
        self.index_ready = false;
        self.phase = StreamPhase::Detached;
    }

    pub(super) fn revalidate_witness(
        &mut self,
        mode: VerifyMode,
        metrics: &mut HistoryMetrics,
    ) -> bool {
        if !matches!(self.phase, StreamPhase::Live | StreamPhase::Rebuilding(_)) {
            return false;
        }
        let Some(cur) = self.at.stamp() else {
            return false;
        };
        if mode == VerifyMode::OnStampChange && cur == self.validated_stamp {
            return true;
        }
        if cur.id() != self.file_id || cur.size() < self.committed_end || cur.size() > MAX_BYTES {
            return false;
        }
        if self.committed_end == 0 {
            self.validated_stamp = cur;
            if cur.size() > self.committed_end {
                self.idle = POLL;
            }
            return true;
        }
        let Some(verified) = verify_prefix_full(
            &self.at,
            self.file_id,
            self.committed_end,
            &self.prefix_digest,
            metrics,
        ) else {
            return false;
        };
        self.validated_stamp = verified;
        if verified.size() > self.committed_end {
            self.idle = POLL;
        }
        true
    }

    pub(super) fn step_open(
        &mut self,
        binding: &Binding,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
    ) -> OpenStep {
        let StreamPhase::Opening {
            mut high_water,
            mut read_offset,
            request,
        } = mem::replace(&mut self.phase, StreamPhase::Detached)
        else {
            return OpenStep::Failed;
        };
        let Some(cur) = self.at.stamp() else {
            return OpenStep::Failed;
        };
        if !self.reconcile_open_stamp(cur, read_offset, &mut high_water, metrics) {
            return OpenStep::Failed;
        }
        if read_offset < high_water {
            match self.advance_open_chunk(world, &mut read_offset, high_water, metrics) {
                Some(true) => {
                    self.phase = StreamPhase::Opening {
                        high_water,
                        read_offset,
                        request,
                    };
                    return OpenStep::Pending;
                }
                Some(false) => {}
                None => return OpenStep::Failed,
            }
        }
        self.finish_open(binding, (high_water, read_offset, request), metrics)
    }

    fn reconcile_open_stamp(
        &mut self,
        cur: FileStamp,
        read_offset: u64,
        high_water: &mut u64,
        metrics: &mut HistoryMetrics,
    ) -> bool {
        if cur.id() != self.file_id || cur.size() < read_offset || cur.size() > MAX_BYTES {
            return false;
        }
        if cur == self.validated_stamp {
            return true;
        }
        if read_offset == 0 {
            self.validated_stamp = cur;
            *high_water = cur.size();
            return true;
        }
        let Some(ok) = verify_prefix_full(
            &self.at,
            self.file_id,
            read_offset,
            &self.prefix_digest,
            metrics,
        ) else {
            return false;
        };
        self.validated_stamp = ok;
        *high_water = ok.size();
        true
    }

    fn advance_open_chunk(
        &mut self,
        world: &mut InstallationWorld,
        read_offset: &mut u64,
        high_water: u64,
        metrics: &mut HistoryMetrics,
    ) -> Option<bool> {
        let StampedBytes { stamp, bytes: buf } =
            read_bounded_chunk(&self.at, self.file_id, *read_offset, high_water, metrics)?;
        if stamp != self.validated_stamp && *read_offset > 0 {
            let ok = verify_prefix_full(
                &self.at,
                self.file_id,
                *read_offset,
                &self.prefix_digest,
                metrics,
            )?;
            self.validated_stamp = ok;
        }
        let Some((cut, lines)) = complete_chunk_cut(&buf) else {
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
        *read_offset = read_offset.saturating_add(u64::try_from(cut).unwrap_or(u64::MAX));
        self.committed_end = *read_offset;
        self.prefix_digest = digest_hex(&self.prefix_hasher);
        let tail_has_nl = buf.get(cut..).is_some_and(|t| t.contains(&b'\n'));
        let more = *read_offset < high_water && (tail_has_nl || buf.len() >= CHUNK_BYTES);
        Some(more)
    }

    fn finish_open(
        &mut self,
        binding: &Binding,
        (mut high_water, read_offset, request): (u64, u64, String),
        metrics: &mut HistoryMetrics,
    ) -> OpenStep {
        let Some(cur) = self.at.stamp() else {
            return OpenStep::Failed;
        };
        if !self.reconcile_open_stamp(cur, read_offset, &mut high_water, metrics) {
            return OpenStep::Failed;
        }
        if high_water > read_offset {
            let rem =
                usize::try_from(high_water.saturating_sub(read_offset)).unwrap_or(CHUNK_BYTES);
            if let Some(probe) = self
                .at
                .read_range(read_offset, rem.min(CHUNK_BYTES), MAX_BYTES)
                && probe.bytes.contains(&b'\n')
            {
                self.phase = StreamPhase::Opening {
                    high_water,
                    read_offset,
                    request,
                };
                return OpenStep::Pending;
            }
        }
        let Some(mut pages) = cut_pages(binding, &request, &self.epoch, &self.items) else {
            return OpenStep::Failed;
        };
        let Some(first) = pages.pop() else {
            return OpenStep::Failed;
        };
        let Ok(sent) = u64::try_from(self.items.len()) else {
            return OpenStep::Failed;
        };
        self.sent = sent;
        self.index_ready = true;
        self.pages = (pages, (!first.complete).then(|| first.cursor.clone()));
        self.phase = StreamPhase::Live;
        OpenStep::Ready(first)
    }

    pub(super) fn begin_resume(&mut self, owner: StreamOwner, request: &str, from: &Value) -> bool {
        let Some(from_off) = self.offset_of(from) else {
            return false;
        };
        let Some(watch) = self.at.watch() else {
            return false;
        };
        let Some(stamp) = self.at.stamp() else {
            return false;
        };
        if stamp.id() != self.file_id
            || stamp.size() < self.committed_end
            || stamp.size() > MAX_BYTES
        {
            return false;
        }
        let rebuild = if from_off < self.sent || stamp.size() > self.committed_end {
            RebuildMode::RebuildIndex
        } else {
            RebuildMode::HashOnly
        };
        let prefix = if self.committed_end == 0 {
            PrefixCheck::Verified
        } else {
            PrefixCheck::Pending
        };
        self.watch = Some(watch);
        self.phase = StreamPhase::Resuming(Box::new(ResumeState {
            owner,
            from_off,
            request: request.to_owned(),
            target_prefix: self.committed_end,
            high_water: stamp.size(),
            scan_offset: 0,
            rebuild,
            prefix,
            verify_hasher: Sha256::new(),
            staged_index: HistoryIndex::default(),
            staged_items: Vec::new(),
            staged_changes: Vec::new(),
            validated_stamp: stamp,
        }));
        true
    }

    pub(super) fn step_resume(
        &mut self,
        binding: &Binding,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
        touched: u64,
    ) -> ResumeStep {
        let StreamPhase::Resuming(mut r) = mem::replace(&mut self.phase, StreamPhase::Detached)
        else {
            return ResumeStep::Fallback;
        };
        if !self.reconcile_resume_stamp(&mut r, metrics) {
            return ResumeStep::Fallback;
        }
        if r.prefix == PrefixCheck::Pending {
            let Some(more) = self.step_resume_prefix(&mut r, world, metrics) else {
                return ResumeStep::Fallback;
            };
            if more || r.high_water > r.target_prefix {
                self.phase = StreamPhase::Resuming(r);
                return ResumeStep::Pending;
            }
            return self.finish_resume(binding, r, metrics, touched);
        }
        if r.scan_offset < r.high_water {
            return match self.step_resume_suffix(&mut r, world, metrics) {
                Some(true) => {
                    self.phase = StreamPhase::Resuming(r);
                    ResumeStep::Pending
                }
                Some(false) => self.finish_resume(binding, r, metrics, touched),
                None => ResumeStep::Fallback,
            };
        }
        self.finish_resume(binding, r, metrics, touched)
    }

    fn reconcile_resume_stamp(&self, r: &mut ResumeState, metrics: &mut HistoryMetrics) -> bool {
        let Some(cur) = self.at.stamp() else {
            return false;
        };
        if cur.id() != self.file_id || cur.size() < r.scan_offset || cur.size() > MAX_BYTES {
            return false;
        }
        if cur == r.validated_stamp {
            return true;
        }
        let next = if r.scan_offset == 0 {
            cur
        } else {
            let expected = digest_hex(&r.verify_hasher);
            let Some(ok) =
                verify_prefix_full(&self.at, self.file_id, r.scan_offset, &expected, metrics)
            else {
                return false;
            };
            ok
        };
        r.validated_stamp = next;
        r.high_water = next.size();
        if r.rebuild == RebuildMode::HashOnly && r.high_water > r.target_prefix {
            r.reset_with_rebuild(r.validated_stamp);
        }
        true
    }

    fn step_resume_hash_chunk(
        &self,
        r: &mut ResumeState,
        metrics: &mut HistoryMetrics,
    ) -> Option<()> {
        let rem = usize::try_from(r.target_prefix.saturating_sub(r.scan_offset))
            .unwrap_or(HASH_CHUNK_BYTES);
        let want = rem.min(HASH_CHUNK_BYTES);
        let chunk = self.at.read_range(r.scan_offset, want, MAX_BYTES)?;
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
        &self,
        r: &mut ResumeState,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
    ) -> Option<bool> {
        if r.rebuild == RebuildMode::RebuildIndex {
            let chunk = read_bounded_chunk(
                &self.at,
                self.file_id,
                r.scan_offset,
                r.target_prefix,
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
            self.step_resume_hash_chunk(r, metrics)?;
        }
        if r.scan_offset < r.target_prefix {
            return Some(true);
        }
        if digest_hex(&r.verify_hasher) != self.prefix_digest {
            return None;
        }
        r.prefix = PrefixCheck::Verified;
        Some(false)
    }

    fn step_resume_suffix(
        &self,
        r: &mut ResumeState,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
    ) -> Option<bool> {
        let chunk =
            read_bounded_chunk(&self.at, self.file_id, r.scan_offset, r.high_water, metrics)?;
        let Some((cut, lines)) = complete_chunk_cut(&chunk.bytes) else {
            return Some(false);
        };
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
        let more = r.scan_offset < r.high_water;
        Some(more)
    }

    fn finish_resume(
        &mut self,
        binding: &Binding,
        mut r: Box<ResumeState>,
        metrics: &mut HistoryMetrics,
        touched: u64,
    ) -> ResumeStep {
        if !self.reconcile_resume_stamp(&mut r, metrics) {
            return ResumeStep::Fallback;
        }
        if r.prefix == PrefixCheck::Pending {
            self.phase = StreamPhase::Resuming(r);
            return ResumeStep::Pending;
        }
        if r.high_water > r.scan_offset {
            let rem =
                usize::try_from(r.high_water.saturating_sub(r.scan_offset)).unwrap_or(CHUNK_BYTES);
            if let Some(probe) = self
                .at
                .read_range(r.scan_offset, rem.min(CHUNK_BYTES), MAX_BYTES)
                && probe.bytes.contains(&b'\n')
            {
                self.phase = StreamPhase::Resuming(r);
                return ResumeStep::Pending;
            }
        }
        self.index = r.staged_index;
        self.index_ready = r.rebuild == RebuildMode::RebuildIndex;
        self.items = r.staged_items;
        for item in r.staged_changes {
            let Some((id, order)) = item_id_order(&item) else {
                return ResumeStep::Fallback;
            };
            self.sent = self.sent.saturating_add(1);
            self.log.push_back((id, order));
        }
        self.log.drain(..self.log.len().saturating_sub(MAX_LOG));
        self.committed_end = r.scan_offset;
        self.prefix_hasher = r.verify_hasher;
        self.prefix_digest = digest_hex(&self.prefix_hasher);
        self.validated_stamp = r.validated_stamp;
        let Some(page) = (r.from_off >= self.base())
            .then(|| self.since(binding, &r.request, r.from_off))
            .flatten()
        else {
            return ResumeStep::Fallback;
        };
        self.owner = Some(r.owner);
        self.idle = POLL;
        self.touched = touched;
        self.phase = StreamPhase::Live;
        ResumeStep::Ready(page)
    }

    fn since(&self, binding: &Binding, request: &str, k: u64) -> Option<Page> {
        let skip = usize::try_from(k.saturating_sub(self.base())).unwrap_or(self.log.len());
        let orders: BTreeSet<usize> = self.log.iter().skip(skip).map(|(_, ord)| *ord).collect();
        let mut items = Vec::with_capacity(orders.len());
        for ord in orders {
            items.push(self.items.get(ord)?.clone());
        }
        let (cursor, n) = (self.cursor(self.sent), items.len().saturating_sub(1));
        let len: usize = items.iter().map(|i| i.to_string().len()).sum();
        let p = Page {
            cursor,
            items,
            complete: true,
        };
        (frame_bytes(binding, request, &p.cursor, len.saturating_add(n)) <= PAGE_BYTES).then_some(p)
    }

    pub(super) fn step_tail(
        &mut self,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
    ) -> Option<Upserts> {
        self.pages = (Vec::new(), None);
        if matches!(self.phase, StreamPhase::Rebuilding(_)) {
            self.step_rebuild_for_tail(world, metrics)?;
            return Some(self.pop_pending());
        }
        let woke = self.watch.as_ref().is_some_and(FileDirty::take);
        self.idle = self.idle.saturating_add(1);
        let draining = self.validated_stamp.size() > self.committed_end;
        let periodic = self.idle >= POLL && !draining && self.pending.is_empty();
        let need_check = self.pending.len() < UPSERT_TURN_ITEMS && (woke || periodic || draining);
        if need_check {
            let mode = if woke || periodic {
                VerifyMode::ForceHash
            } else {
                VerifyMode::OnStampChange
            };
            self.poll_tail_file(world, mode, metrics)?;
        }
        let out = self.pop_pending();
        if !self.pending.is_empty() || self.validated_stamp.size() > self.committed_end {
            self.idle = 0;
        }
        Some(out)
    }

    fn poll_tail_file(
        &mut self,
        world: &mut InstallationWorld,
        mode: VerifyMode,
        metrics: &mut HistoryMetrics,
    ) -> Option<()> {
        self.idle = 0;
        if !self.revalidate_witness(mode, metrics) {
            return None;
        }
        if self.validated_stamp.size() <= self.committed_end {
            return Some(());
        }
        if !self.index_ready && self.committed_end > 0 {
            self.start_rebuild_for_tail();
            self.step_rebuild_for_tail(world, metrics)?;
            self.idle = POLL;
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

    fn step_rebuild_for_tail(
        &mut self,
        world: &mut InstallationWorld,
        metrics: &mut HistoryMetrics,
    ) -> Option<()> {
        let StreamPhase::Rebuilding(mut rb) = mem::replace(&mut self.phase, StreamPhase::Live)
        else {
            return Some(());
        };
        if !self.revalidate_witness(VerifyMode::OnStampChange, metrics) {
            return None;
        }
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
        self.idle = POLL;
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
        Some(())
    }
}

fn item_id_order(item: &Value) -> Option<(String, usize)> {
    let id = item.get("id")?.as_str()?.to_owned();
    let order: usize = serde_json::from_value(item.get("order")?.clone()).ok()?;
    Some((id, order))
}

fn fold_one_item(items: &mut Vec<Value>, item: &Value, id: &str, order: usize) -> Option<()> {
    let len = items.len();
    match items.get_mut(order) {
        Some(slot) if slot.get("id").and_then(Value::as_str) == Some(id) => *slot = item.clone(),
        None if order == len => items.push(item.clone()),
        Some(_) | None => return None,
    }
    Some(())
}

fn fold_snapshot_items(items: &mut Vec<Value>, changes: Vec<Value>) -> Option<()> {
    for item in changes {
        let (id, order) = item_id_order(&item)?;
        fold_one_item(items, &item, &id, order)?;
    }
    Some(())
}
